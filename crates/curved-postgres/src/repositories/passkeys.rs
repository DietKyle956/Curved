//! WebAuthn credential storage, ported from
//! `src/adapters/postgres/repositories/passkeys.ts`.
//!
//! Credentials keep their verification material verbatim: the public key is
//! stored as `bytea`, transports as `text[]`, and the signature counter as
//! `bigint`. Listing is ordered by `created_at asc, id asc` exactly as the
//! TypeScript repository.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use curved_application::ports::{CreatePasskeyInput, PasskeyRecord, PasskeyRepository, PortError};
use curved_domain::PasskeyDeviceType;

use crate::db::{PgStore, backend, duplicate, invariant};

/// A decoded `passkey_credentials` row.
#[derive(sqlx::FromRow)]
struct PasskeyRow {
    id: String,
    public_key: Vec<u8>,
    counter: i64,
    transports: Option<Vec<String>>,
    device_type: String,
    backed_up: bool,
    nickname: String,
    rp_id: Option<String>,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
}

/// Parses the stored device type; unknown values are a backend error.
fn parse_device_type(raw: &str) -> Result<PasskeyDeviceType, PortError> {
    match raw {
        "singleDevice" => Ok(PasskeyDeviceType::SingleDevice),
        "multiDevice" => Ok(PasskeyDeviceType::MultiDevice),
        _ => Err(invariant(format!("unknown passkey device type {raw:?}"))),
    }
}

fn device_type_str(device_type: PasskeyDeviceType) -> &'static str {
    match device_type {
        PasskeyDeviceType::SingleDevice => "singleDevice",
        PasskeyDeviceType::MultiDevice => "multiDevice",
    }
}

impl PasskeyRow {
    fn into_record(self) -> Result<PasskeyRecord, PortError> {
        let device_type = parse_device_type(&self.device_type)?;
        Ok(PasskeyRecord {
            id: self.id,
            nickname: self.nickname,
            device_type,
            backed_up: self.backed_up,
            rp_id: self.rp_id,
            public_key: self.public_key,
            counter: self.counter,
            transports: self.transports.unwrap_or_default(),
            created_at: self.created_at,
            last_used_at: self.last_used_at,
        })
    }
}

/// Count rows from `count(*)::int`.
#[derive(sqlx::FromRow)]
struct CountRow {
    count: i32,
}

#[async_trait]
impl PasskeyRepository for PgStore {
    async fn create(&self, input: CreatePasskeyInput) -> Result<PasskeyRecord, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, PasskeyRow>(
                    "insert into passkey_credentials
             (id, public_key, counter, transports, device_type, backed_up, nickname, rp_id)
           values ($1, $2, $3, $4, $5, $6, $7, $8)
           returning id, public_key, counter, transports, device_type, backed_up, nickname, rp_id, created_at, last_used_at",
                )
                .bind(input.id)
                .bind(input.public_key)
                .bind(input.counter)
                .bind(input.transports)
                .bind(device_type_str(input.device_type))
                .bind(input.backed_up)
                .bind(input.nickname)
                .bind(input.rp_id),
            )
            .await
            .map_err(|error| duplicate(error, "this passkey is already registered"))?;
        let row = row.ok_or_else(|| invariant("passkey insert returned no row"))?;
        row.into_record()
    }

    async fn list(&self) -> Result<Vec<PasskeyRecord>, PortError> {
        let rows = self
            .fetch_all(sqlx::query_as::<_, PasskeyRow>(
                "select id, public_key, counter, transports, device_type, backed_up, nickname, rp_id, created_at, last_used_at
         from passkey_credentials
         order by created_at asc, id asc",
            ))
            .await
            .map_err(backend)?;
        rows.into_iter()
            .map(PasskeyRow::into_record)
            .collect::<Result<Vec<_>, _>>()
    }

    async fn count(&self) -> Result<i64, PortError> {
        let row = self
            .fetch_optional(sqlx::query_as::<_, CountRow>(
                "select count(*)::int as count from passkey_credentials",
            ))
            .await
            .map_err(backend)?;
        Ok(row.map_or(0, |row| i64::from(row.count)))
    }

    async fn list_for_rp_id(&self, rp_id: &str) -> Result<Vec<PasskeyRecord>, PortError> {
        let rows = self
            .fetch_all(
                sqlx::query_as::<_, PasskeyRow>(
                    "select id, public_key, counter, transports, device_type, backed_up, nickname, rp_id, created_at, last_used_at
         from passkey_credentials
         where rp_id = $1
         order by created_at asc, id asc",
                )
                .bind(rp_id),
            )
            .await
            .map_err(backend)?;
        rows.into_iter()
            .map(PasskeyRow::into_record)
            .collect::<Result<Vec<_>, _>>()
    }

    async fn count_for_rp_id(&self, rp_id: &str) -> Result<i64, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, CountRow>(
                    "select count(*)::int as count
         from passkey_credentials
         where rp_id = $1",
                )
                .bind(rp_id),
            )
            .await
            .map_err(backend)?;
        Ok(row.map_or(0, |row| i64::from(row.count)))
    }

    async fn find_by_id(&self, id: &str) -> Result<Option<PasskeyRecord>, PortError> {
        let row = self
            .fetch_optional(
                sqlx::query_as::<_, PasskeyRow>(
                    "select id, public_key, counter, transports, device_type, backed_up, nickname, rp_id, created_at, last_used_at
         from passkey_credentials
         where id = $1",
                )
                .bind(id),
            )
            .await
            .map_err(backend)?;
        row.map(PasskeyRow::into_record).transpose()
    }

    async fn update_counter(&self, id: &str, counter: i64) -> Result<(), PortError> {
        let row = self
            .fetch_row(
                sqlx::query(
                    "update passkey_credentials
         set counter = $2, last_used_at = now()
         where id = $1
         returning id",
                )
                .bind(id)
                .bind(counter),
            )
            .await
            .map_err(backend)?;
        if row.is_none() {
            return Err(invariant("passkey counter update returned no row"));
        }
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<bool, PortError> {
        let row = self
            .fetch_row(
                sqlx::query("delete from passkey_credentials where id = $1 returning id").bind(id),
            )
            .await
            .map_err(backend)?;
        Ok(row.is_some())
    }
}
