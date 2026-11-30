-- Deleting a project removes everything the project owned: its issues, their
-- timeline events, its labels and label links, and every blocking relation that
-- touched one of its issues. Projects stay human-managed, so the delete path is
-- reachable only through the human-only service use case; agents have no tool
-- for it.
--
-- 0002 deliberately avoided `on delete cascade` and made issue_events
-- append-only. This migration supersedes that for project deletion only: the
-- cascade removes owned rows, and the append-only trigger keeps rejecting
-- UPDATE always and DELETE outside the delete transaction.
--
-- A project delete therefore does not rewrite history freely; it is the single
-- authorized way to destroy it, and it says so in the schema.

alter table issues
  drop constraint issues_project_id_fkey,
  add constraint issues_project_id_fkey
    foreign key (project_id) references projects(id) on delete cascade;

alter table labels
  drop constraint labels_project_id_fkey,
  add constraint labels_project_id_fkey
    foreign key (project_id) references projects(id) on delete cascade;

-- Issues are only ever removed as part of their project, but a cascade can
-- visit a parent before its children, so the self-reference cascades too.
alter table issues
  drop constraint issues_parent_id_fkey,
  add constraint issues_parent_id_fkey
    foreign key (parent_id) references issues(id) on delete cascade;

alter table issue_events
  drop constraint issue_events_issue_id_fkey,
  add constraint issue_events_issue_id_fkey
    foreign key (issue_id) references issues(id) on delete cascade;

alter table issue_labels
  drop constraint issue_labels_issue_id_fkey,
  add constraint issue_labels_issue_id_fkey
    foreign key (issue_id) references issues(id) on delete cascade,
  drop constraint issue_labels_label_id_fkey,
  add constraint issue_labels_label_id_fkey
    foreign key (label_id) references labels(id) on delete cascade;

alter table issue_relations
  drop constraint issue_relations_blocking_issue_id_fkey,
  add constraint issue_relations_blocking_issue_id_fkey
    foreign key (blocking_issue_id) references issues(id) on delete cascade,
  drop constraint issue_relations_blocked_issue_id_fkey,
  add constraint issue_relations_blocked_issue_id_fkey
    foreign key (blocked_issue_id) references issues(id) on delete cascade;

-- UPDATE stays forbidden unconditionally. DELETE is allowed only inside the
-- transaction that sets `curved.purge_issue_history` to `on`, which the project
-- delete use case does with `set_config(..., true)` so the permission dies with
-- the transaction. Every other DELETE still raises SQLSTATE 23001.
create or replace function issue_events_append_only() returns trigger
language plpgsql
as $$
begin
  if tg_op = 'DELETE'
     and coalesce(current_setting('curved.purge_issue_history', true), 'off') = 'on' then
    return old;
  end if;

  raise exception 'issue_events is append-only: % is not allowed', tg_op
    using errcode = '23001';
end;
$$;
