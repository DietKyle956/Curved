-- CRV-27 scopes the claim fence to one active issue per agent per project,
-- not one per agent globally. An agent may hold an issue in progress or in
-- review in each of several projects. Releasing, reviewing, blocking, and
-- human moves are unchanged, so no backfill is needed: an agent holding a
-- single issue still satisfies the narrower per-project rule.
drop index issues_one_active_claim_per_agent;

create unique index issues_one_active_claim_per_agent_project
  on issues (claimed_by, project_id)
  where status in ('in_progress', 'in_review') and claimed_by is not null;
