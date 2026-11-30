-- Spec issues are planning containers: humans own every status edge, agents
-- never claim them, and a spec cannot reach Done while a direct child is open.
-- The service layer owns those rules, like the status matrix; the database owns
-- only the column and the new event kind.
alter table issues add column is_spec boolean not null default false;

alter table issue_events
  drop constraint issue_events_kind_valid,
  add constraint issue_events_kind_valid check (kind in (
    'created', 'status', 'comment', 'claim', 'release', 'review_submitted',
    'blocked', 'unblocked', 'labels', 'relation', 'spec'
  ));
