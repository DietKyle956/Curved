#!/usr/bin/env bash
# Apply the GitHub repository settings the integration-branch workflow needs.
#
# `working` is the CI-gated integration branch: feature pull requests target it,
# the `Verify`, `Parity`, and `Rust` checks are required, and only merge commits
# are allowed so the released history is merge commits only. `main` is the
# released branch: it is written only by a human promotion merge, so it carries
# no required status checks of its own (the `working` tip is gated by the
# required `Verify`, `Parity`, and `Rust` checks on its feature PRs, and the
# push to `main` runs all three before `deploy`).
#
# This script never creates the `working` branch. Create it once from main:
#
#   git push origin main:working
#
# Usage: scripts/configure-github.sh [--dry-run] [-h|--help]
#
# GH_REPO overrides the target repository (owner/name); otherwise the repository
# of the current checkout is used. Requires an authenticated `gh` with admin
# rights on the repository. Re-running is safe: it is idempotent.

set -euo pipefail

dry_run=0

usage() {
  cat <<'EOF'
Usage: scripts/configure-github.sh [--dry-run] [-h|--help]

Apply the GitHub settings for the integration-branch workflow:
  - Actions workflow permissions: read-only token, Actions may create and
    approve pull requests
  - Merge commits only; squash, rebase, and auto-merge disabled; head
    branches deleted on merge
  - `working` protection: required `Verify`, `Parity`, and `Rust` checks, no
    force pushes, no deletions
  - `main` protection: no required checks, no force pushes, no deletions

The `working` branch must already exist; it is never created here.

Options:
  --dry-run   Print the planned API calls and JSON bodies, contact nothing,
              then exit 0.
  -h, --help  Show this help.
EOF
}

die() {
  printf 'configure-github: %s\n' "$*" >&2
  exit 1
}

say() {
  printf '%s\n' "$*"
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --dry-run) dry_run=1 ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown argument: $1 (try --help)" ;;
  esac
  shift
done

# Resolve the repository. A dry run must not contact GitHub, so when GH_REPO is
# unset it prints a placeholder instead of asking `gh`.
repo="${GH_REPO:-}"
if [ -z "$repo" ]; then
  if [ "$dry_run" -eq 1 ]; then
    repo="<owner>/<repo>"
  else
    command -v gh >/dev/null 2>&1 || die "gh is required but was not found on PATH"
    repo="$(gh repo view --json nameWithOwner -q .nameWithOwner)" \
      || die "cannot resolve the repository; set GH_REPO or run inside a checkout"
  fi
fi

# `working`: feature pull requests land here behind the required Verify, Parity,
# and Rust checks. `main`: reached only by a human promotion merge, so no
# required check; the feature PRs were checked on `working`, and the push to
# `main` is verified again before deploy.
working_body='{"required_status_checks":{"strict":false,"contexts":["Verify","Parity","Rust"]},"enforce_admins":false,"required_pull_request_reviews":null,"restrictions":null,"required_linear_history":false,"allow_force_pushes":false,"allow_deletions":false,"required_conversation_resolution":false}'
main_body='{"required_status_checks":null,"enforce_admins":false,"required_pull_request_reviews":null,"restrictions":null,"required_linear_history":false,"allow_force_pushes":false,"allow_deletions":false,"required_conversation_resolution":false}'

if [ "$dry_run" -eq 1 ]; then
  say "[dry-run] target repository: $repo"
  say "[dry-run] GET repos/$repo/branches/working (precondition: the branch must already exist)"
  say "[dry-run] PUT repos/$repo/actions/permissions/workflow -F default_workflow_permissions=read -F can_approve_pull_request_reviews=true"
  say "[dry-run] PATCH repos/$repo -F allow_merge_commit=true -F allow_squash_merge=false -F allow_rebase_merge=false -F delete_branch_on_merge=true -F allow_auto_merge=false"
  say "[dry-run] PUT repos/$repo/branches/working/protection (body below)"
  say "          body: $working_body"
  say "[dry-run] PUT repos/$repo/branches/main/protection (body below)"
  say "          body: $main_body"
  say "[dry-run] no requests were sent."
  exit 0
fi

# Refuse to continue when `working` does not exist: branch protection would
# fail halfway through, after the other settings had already changed. A missing
# branch is the operator's one manual step.
branch_out="$(gh api "repos/$repo/branches/working" 2>&1)" || {
  case "$branch_out" in
    *"Not Found"*|*404*|*"not found"*)
      printf 'configure-github: branch `working` does not exist on %s.\n' "$repo" >&2
      printf '\nCreate it once from main, then re-run this script:\n\n  git push origin main:working\n\n' >&2
      ;;
    *)
      printf 'configure-github: cannot read branch `working` on %s:\n%s\n' "$repo" "$branch_out" >&2
      printf 'Check `gh auth status` and your admin access to the repository.\n' >&2
      ;;
  esac
  exit 1
}

say "Applying settings to $repo"

gh api --method PUT "repos/$repo/actions/permissions/workflow" \
  -F default_workflow_permissions=read \
  -F can_approve_pull_request_reviews=true

gh api --method PATCH "repos/$repo" \
  -F allow_merge_commit=true \
  -F allow_squash_merge=false \
  -F allow_rebase_merge=false \
  -F delete_branch_on_merge=true \
  -F allow_auto_merge=false

printf '%s' "$working_body" | gh api --method PUT "repos/$repo/branches/working/protection" --input -
printf '%s' "$main_body" | gh api --method PUT "repos/$repo/branches/main/protection" --input -

say ""
say "Repository merge settings:"
gh api "repos/$repo" --jq '{allow_merge_commit, allow_squash_merge, allow_rebase_merge, delete_branch_on_merge, allow_auto_merge}'

say "Actions workflow permissions:"
gh api "repos/$repo/actions/permissions/workflow" --jq '{default_workflow_permissions, can_approve_pull_request_reviews}'

say "working protection:"
gh api "repos/$repo/branches/working/protection" --jq '{required_status_checks: (.required_status_checks.contexts // []), required_pull_request_reviews: (.required_pull_request_reviews != null), enforce_admins: .enforce_admins.enabled, allow_force_pushes: .allow_force_pushes.enabled, allow_deletions: .allow_deletions.enabled}'

say "main protection:"
gh api "repos/$repo/branches/main/protection" --jq '{required_status_checks: (.required_status_checks.contexts // []), required_pull_request_reviews: (.required_pull_request_reviews != null), enforce_admins: .enforce_admins.enabled, allow_force_pushes: .allow_force_pushes.enabled, allow_deletions: .allow_deletions.enabled}'

say ""
say "configure-github: done."
