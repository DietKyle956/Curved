-- An issue may be related to at most one feature of its own project. Specs are
-- issues (`is_spec`), so they use the same column and constraint.
--
-- The composite foreign key keeps the relation inside one project. A feature
-- row is removed only by the project delete cascade, and the column list on
-- `on delete set null` clears the link safely while leaving the rest of the
-- row alone.
alter table project_features
  add constraint project_features_project_id_id_unique unique (project_id, id);

alter table issues
  add column feature_id integer,
  add constraint issues_feature_fkey
    foreign key (project_id, feature_id)
    references project_features (project_id, id)
    on delete set null (feature_id);

create index issues_feature_id_idx on issues (feature_id);

alter table issue_events
  drop constraint issue_events_kind_valid,
  add constraint issue_events_kind_valid check (kind in (
    'created', 'status', 'comment', 'claim', 'release', 'review_submitted',
    'blocked', 'unblocked', 'labels', 'relation', 'spec', 'feature'
  ));
