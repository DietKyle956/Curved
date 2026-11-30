-- A project's numbered plan list: F1, F2, ... Each project numbers its own
-- features, so the pair (project_id, number) is the stable public reference.
-- The three statuses and their edges are service-layer rules; the database
-- owns only the values a row may hold.
--
-- Numbering: allocation locks the project row, then reads max(number) + 1 for
-- that project inside the same transaction. The lock serializes concurrent
-- creators per project, and the unique constraint is the backstop. The read is
-- a separate statement after the lock, never a snapshot taken before it.
create table project_features (
  id integer generated always as identity primary key,
  project_id integer not null references projects(id) on delete cascade,
  number integer not null,
  title text not null,
  description text not null default '',
  status text not null default 'planned',
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),

  constraint project_features_project_number_unique unique (project_id, number),
  constraint project_features_number_positive check (number > 0),
  constraint project_features_title_length check (
    char_length(btrim(title)) between 1 and 200
  ),
  constraint project_features_description_length check (
    char_length(description) <= 20000
  ),
  constraint project_features_status_valid check (
    status in ('planned', 'in_progress', 'done')
  )
);

create index project_features_project_id_idx on project_features (project_id);

-- Features are part of a project's plan, so every change wakes the same
-- `issues_changed` stream as the project's issues. The payload is only the
-- project id: a hint to refetch, never the source of truth.
create function notify_project_feature_change() returns trigger
language plpgsql
as $$
begin
  perform pg_notify('issues_changed', new.project_id::text);
  return new;
end;
$$;

create trigger project_features_notify_change_after_insert
after insert on project_features
for each row execute function notify_project_feature_change();

create trigger project_features_notify_change_after_update
after update on project_features
for each row execute function notify_project_feature_change();
