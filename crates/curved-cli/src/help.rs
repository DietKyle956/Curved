//! The single source of truth for CLI help: the top-level usage block and the
//! per-command help printed by `--help`, `-h`, and `help <command>...`.
//!
//! Keep this file in sync with the parsers; any flag a parser accepts belongs in
//! that command's `options`, and `docs/cli.md` documents the same surface for
//! humans.

pub const DOCS_PATH: &str = "docs/cli.md";

/// A positional argument of one command.
pub struct CommandArgument {
    /// Bare name without brackets, e.g. `KEY` or `name...`.
    pub name: &'static str,
    pub required: bool,
    pub summary: &'static str,
}

/// A flag of one command, excluding the global options added to every command.
pub struct CommandOption {
    pub flag: &'static str,
    /// Rendered value placeholder, e.g. `<text>`; omitted for boolean flags.
    pub value: Option<&'static str>,
    pub summary: &'static str,
}

/// Help for one command path, such as `issue move`.
pub struct CommandHelp {
    /// Path words; empty for the root command.
    pub path: &'static [&'static str],
    /// One-line summary used in the top-level command list.
    pub summary: &'static str,
    /// Synopsis after `curved `, e.g. `issue move <KEY> <status>`.
    pub synopsis: &'static str,
    pub description: Option<&'static str>,
    pub arguments: &'static [CommandArgument],
    pub options: &'static [CommandOption],
}

const GLOBAL_OPTIONS: &[CommandOption] = &[
    CommandOption {
        flag: "--json",
        value: None,
        summary: "Print machine-readable JSON on stdout",
    },
    CommandOption {
        flag: "-h, --help",
        value: None,
        summary: "Print this command's help and exit",
    },
];

/// The description column of the top-level command list.
const SUMMARY_COLUMN: usize = 30;

/// Every command, ordered as the top-level usage lists them.
pub const COMMANDS: &[CommandHelp] = &[
    CommandHelp {
        path: &[],
        summary: "Show the top-level usage",
        synopsis: "<command> [options]",
        description: Some(
            "Run `curved <command> --help` for a command's synopsis, arguments, and flags.",
        ),
        arguments: &[],
        options: &[],
    },
    CommandHelp {
        path: &["migrate"],
        summary: "Apply pending database migrations",
        synopsis: "migrate",
        description: Some("Applies every pending migration and prints the applied names."),
        arguments: &[],
        options: &[],
    },
    CommandHelp {
        path: &["project"],
        summary: "Create, list, show, edit, archive, restore, and delete projects",
        synopsis: "project <subcommand>",
        description: Some(
            "Manage projects. A project key never changes, archive is reversible, and delete removes the project with its issues and history for good.",
        ),
        arguments: &[],
        options: &[],
    },
    CommandHelp {
        path: &["project", "add"],
        summary: "Create a project",
        synopsis: "project add <KEY> <name...> [--summary <text>] [--description <text>] [--status <status>] [--priority <1-4>] [--start <date>] [--target <date>]",
        description: Some("Creates a project; the status defaults to `planned`."),
        arguments: &[
            CommandArgument {
                name: "KEY",
                required: true,
                summary: "Project key: upper-case letters and digits, 2 to 10 characters",
            },
            CommandArgument {
                name: "name...",
                required: true,
                summary: "Project name; the remaining words are joined with spaces",
            },
        ],
        options: &[
            CommandOption {
                flag: "--summary",
                value: Some("<text>"),
                summary: "Set the summary",
            },
            CommandOption {
                flag: "--description",
                value: Some("<text>"),
                summary: "Set the description",
            },
            CommandOption {
                flag: "--status",
                value: Some("<status>"),
                summary: "Set the status",
            },
            CommandOption {
                flag: "--priority",
                value: Some("<1-4>"),
                summary: "Set the priority, 1 highest",
            },
            CommandOption {
                flag: "--start",
                value: Some("<date>"),
                summary: "Set the start date",
            },
            CommandOption {
                flag: "--target",
                value: Some("<date>"),
                summary: "Set the target date",
            },
        ],
    },
    CommandHelp {
        path: &["project", "list"],
        summary: "List active projects (or all with --all), ordered by key",
        synopsis: "project list [--all]",
        description: Some(
            "Lists projects ordered by key; columns are key, name, status, priority (or `-`), done/total progress, target date (or `-`), and `no`/`yes` for archived.",
        ),
        arguments: &[],
        options: &[CommandOption {
            flag: "--all",
            value: None,
            summary: "Include archived projects",
        }],
    },
    CommandHelp {
        path: &["project", "show"],
        summary: "Show project properties and progress",
        synopsis: "project show <KEY>",
        description: Some(
            "Prints the project with its summary, description, dates, progress, and archive state.",
        ),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Project key",
        }],
        options: &[],
    },
    CommandHelp {
        path: &["project", "edit"],
        summary: "Edit a project",
        synopsis: "project edit <KEY> [--name <name>] [--summary <text>] [--description <text>] [--status <status>] [--priority <1-4|none>] [--start <date|none>] [--target <date|none>]",
        description: Some("Updates the given fields; `none` clears the priority or a date."),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Project key",
        }],
        options: &[
            CommandOption {
                flag: "--name",
                value: Some("<name>"),
                summary: "Set the name",
            },
            CommandOption {
                flag: "--summary",
                value: Some("<text>"),
                summary: "Set the summary",
            },
            CommandOption {
                flag: "--description",
                value: Some("<text>"),
                summary: "Set the description",
            },
            CommandOption {
                flag: "--status",
                value: Some("<status>"),
                summary: "Set the status",
            },
            CommandOption {
                flag: "--priority",
                value: Some("<1-4|none>"),
                summary: "Set the priority, or `none` to clear it",
            },
            CommandOption {
                flag: "--start",
                value: Some("<date|none>"),
                summary: "Set the start date, or `none` to clear it",
            },
            CommandOption {
                flag: "--target",
                value: Some("<date|none>"),
                summary: "Set the target date, or `none` to clear it",
            },
        ],
    },
    CommandHelp {
        path: &["project", "archive"],
        summary: "Archive a project",
        synopsis: "project archive <KEY>",
        description: Some(
            "Archives a project; it stays readable and its issues stay writable. Archive is reversible.",
        ),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Project key",
        }],
        options: &[],
    },
    CommandHelp {
        path: &["project", "restore"],
        summary: "Restore an archived project",
        synopsis: "project restore <KEY>",
        description: None,
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Project key",
        }],
        options: &[],
    },
    CommandHelp {
        path: &["project", "delete"],
        summary: "Delete a project with its issues and history",
        synopsis: "project delete <KEY> --yes",
        description: Some(
            "Deletes a project permanently with its issues, timeline events, labels, and blocking relations. `--yes` is required because there is no restore; the freed key can be created again.",
        ),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Project key",
        }],
        options: &[CommandOption {
            flag: "--yes",
            value: None,
            summary: "Confirm the irreversible delete",
        }],
    },
    CommandHelp {
        path: &["issue"],
        summary: "Create, edit, list, label, show, and move issues",
        synopsis: "issue <subcommand>",
        description: Some(
            "Manage issues and their event timeline. Every status change is an append-only event.",
        ),
        arguments: &[],
        options: &[],
    },
    CommandHelp {
        path: &["issue", "add"],
        summary: "Create an issue",
        synopsis: "issue add <PROJECT> <title...> [--description <text>] [--priority <1-4>] [--status <status>] [--parent <KEY>] [--spec] [--as-agent]",
        description: Some(
            "Creates an issue; keys are assigned atomically per project. `--spec` creates a human-owned spec in Todo; specs never enter Backlog or Review and agents never claim them. `--as-agent` creates the issue as the agent behind `CURVED_AGENT_TOKEN`.",
        ),
        arguments: &[
            CommandArgument {
                name: "PROJECT",
                required: true,
                summary: "Project key",
            },
            CommandArgument {
                name: "title...",
                required: true,
                summary: "Issue title; the remaining words are joined with spaces",
            },
        ],
        options: &[
            CommandOption {
                flag: "--description",
                value: Some("<text>"),
                summary: "Set the description",
            },
            CommandOption {
                flag: "--priority",
                value: Some("<1-4>"),
                summary: "Set the priority, 1 highest",
            },
            CommandOption {
                flag: "--status",
                value: Some("<status>"),
                summary: "Set the initial status",
            },
            CommandOption {
                flag: "--parent",
                value: Some("<KEY>"),
                summary: "Set the parent issue key",
            },
            CommandOption {
                flag: "--spec",
                value: None,
                summary: "Create a spec issue, always in Todo and human-owned",
            },
            CommandOption {
                flag: "--as-agent",
                value: None,
                summary: "Create the issue as the agent behind CURVED_AGENT_TOKEN",
            },
        ],
    },
    CommandHelp {
        path: &["issue", "edit"],
        summary: "Edit an issue's title, description, or priority",
        synopsis: "issue edit <KEY> [--title <text>] [--description <text>] [--priority <1-4>] [--actor <agent|human|git|system>] [--agent <name>]",
        description: Some(
            "Updates the given fields; at least one field is required. Field edits append no event. Humans only.",
        ),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Issue key",
        }],
        options: &[
            CommandOption {
                flag: "--title",
                value: Some("<text>"),
                summary: "Set the title",
            },
            CommandOption {
                flag: "--description",
                value: Some("<text>"),
                summary: "Set the description",
            },
            CommandOption {
                flag: "--priority",
                value: Some("<1-4>"),
                summary: "Set the priority, 1 highest",
            },
            CommandOption {
                flag: "--actor",
                value: Some("<agent|human|git|system>"),
                summary: "Actor recorded on the edit",
            },
            CommandOption {
                flag: "--agent",
                value: Some("<name>"),
                summary: "Agent name for an agent actor",
            },
        ],
    },
    CommandHelp {
        path: &["issue", "list"],
        summary: "List issues ordered by project and number",
        synopsis: "issue list [PROJECT] [--status <status>] [--as-agent]",
        description: Some(
            "Lists issues, optionally scoped to one project or status; the fifth column is the blocked reason or `-`, and the sixth is `spec` or `-`. `--as-agent` resolves allowed transitions relative to the agent behind `CURVED_AGENT_TOKEN`.",
        ),
        arguments: &[CommandArgument {
            name: "PROJECT",
            required: false,
            summary: "Project key to scope the list",
        }],
        options: &[
            CommandOption {
                flag: "--status",
                value: Some("<status>"),
                summary: "Filter by issue status",
            },
            CommandOption {
                flag: "--as-agent",
                value: None,
                summary: "Resolve allowed transitions relative to the agent behind CURVED_AGENT_TOKEN",
            },
        ],
    },
    CommandHelp {
        path: &["issue", "label"],
        summary: "Replace an issue's label set",
        synopsis: "issue label <KEY> [label...] [--actor <agent|human|git|system>] [--agent <name>]",
        description: Some(
            "Replaces the issue's label set; each positional after KEY is one label, and passing no labels clears the set. The whole replacement is one `labels` event. Humans only.",
        ),
        arguments: &[
            CommandArgument {
                name: "KEY",
                required: true,
                summary: "Issue key",
            },
            CommandArgument {
                name: "label...",
                required: false,
                summary: "Labels to set; no labels clears the set",
            },
        ],
        options: &[
            CommandOption {
                flag: "--actor",
                value: Some("<agent|human|git|system>"),
                summary: "Actor recorded on the event",
            },
            CommandOption {
                flag: "--agent",
                value: Some("<name>"),
                summary: "Agent name for an agent actor",
            },
        ],
    },
    CommandHelp {
        path: &["issue", "comment"],
        summary: "Append a comment event to an issue",
        synopsis: "issue comment <KEY> ( <body...> | --body-file <path> ) [--as-agent | --actor <agent|human|git|system> [--agent <name>]]",
        description: Some(
            "Appends a comment event to the issue's timeline. `--body-file` reads the body from a file, for multi-line bodies and plans that do not fit safely in argv; the body is trimmed and must not be empty. `--as-agent` attributes the comment to the agent behind `CURVED_AGENT_TOKEN` and cannot be combined with `--actor`/`--agent`.",
        ),
        arguments: &[
            CommandArgument {
                name: "KEY",
                required: true,
                summary: "Issue key",
            },
            CommandArgument {
                name: "body...",
                required: false,
                summary: "Comment body; the remaining words are joined with spaces, or pass --body-file",
            },
        ],
        options: &[
            CommandOption {
                flag: "--body-file",
                value: Some("<path>"),
                summary: "Read the body from a file instead of argv",
            },
            CommandOption {
                flag: "--as-agent",
                value: None,
                summary: "Attribute the comment to the agent behind CURVED_AGENT_TOKEN; excludes --actor and --agent",
            },
            CommandOption {
                flag: "--actor",
                value: Some("<agent|human|git|system>"),
                summary: "Actor recorded on the event",
            },
            CommandOption {
                flag: "--agent",
                value: Some("<name>"),
                summary: "Agent name for an agent actor",
            },
        ],
    },
    CommandHelp {
        path: &["issue", "block"],
        summary: "Block a claimed issue with a reason",
        synopsis: "issue block <KEY> <reason...>",
        description: Some(
            "Blocks a claimed issue with a reason, returns it to `todo`, clears the claim, and appends a `blocked` event. Requires `CURVED_AGENT_TOKEN`.",
        ),
        arguments: &[
            CommandArgument {
                name: "KEY",
                required: true,
                summary: "Issue key",
            },
            CommandArgument {
                name: "reason...",
                required: true,
                summary: "Blocked reason; the remaining words are joined with spaces",
            },
        ],
        options: &[],
    },
    CommandHelp {
        path: &["issue", "unblock"],
        summary: "Clear a blocked issue's reason",
        synopsis: "issue unblock <KEY> [--actor <agent|human|git|system>] [--agent <name>]",
        description: Some(
            "Clears a blocked issue's reason and appends an `unblocked` event; humans only.",
        ),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Issue key",
        }],
        options: &[
            CommandOption {
                flag: "--actor",
                value: Some("<agent|human|git|system>"),
                summary: "Actor recorded on the event",
            },
            CommandOption {
                flag: "--agent",
                value: Some("<name>"),
                summary: "Agent name for an agent actor",
            },
        ],
    },
    CommandHelp {
        path: &["issue", "relate"],
        summary: "Record that one issue blocks another",
        synopsis: "issue relate <BLOCKED> <BLOCKING> [--as-agent | --actor <agent|human|git|system> [--agent <name>]]",
        description: Some(
            "Records that BLOCKING blocks BLOCKED. Humans and agents may add relations in any project, without claiming either issue; the edge is idempotent, so a duplicate add exits 0 and writes no event. A self-relation or an unknown key keeps its error. `--as-agent` attributes the relation to the agent behind `CURVED_AGENT_TOKEN` and cannot be combined with `--actor`/`--agent`.",
        ),
        arguments: &[
            CommandArgument {
                name: "BLOCKED",
                required: true,
                summary: "Issue that gets the edge, i.e. the one that is blocked",
            },
            CommandArgument {
                name: "BLOCKING",
                required: true,
                summary: "Issue that blocks it",
            },
        ],
        options: &[
            CommandOption {
                flag: "--as-agent",
                value: None,
                summary: "Attribute the relation to the agent behind CURVED_AGENT_TOKEN; excludes --actor and --agent",
            },
            CommandOption {
                flag: "--actor",
                value: Some("<agent|human|git|system>"),
                summary: "Actor recorded on the event",
            },
            CommandOption {
                flag: "--agent",
                value: Some("<name>"),
                summary: "Agent name for an agent actor",
            },
        ],
    },
    CommandHelp {
        path: &["issue", "unrelate"],
        summary: "Remove a blocking relation between two issues",
        synopsis: "issue unrelate <BLOCKED> <BLOCKING> [--as-agent | --actor <agent|human|git|system> [--agent <name>]]",
        description: Some(
            "Removes the relation where BLOCKING blocks BLOCKED. Humans and agents may remove relations in any project, without claiming either issue; removal is idempotent, so a missing edge exits 0 and writes no event. A self-relation or an unknown key keeps its error. `--as-agent` attributes the removal to the agent behind `CURVED_AGENT_TOKEN` and cannot be combined with `--actor`/`--agent`.",
        ),
        arguments: &[
            CommandArgument {
                name: "BLOCKED",
                required: true,
                summary: "Issue that holds the edge, i.e. the one that is blocked",
            },
            CommandArgument {
                name: "BLOCKING",
                required: true,
                summary: "Issue that blocks it",
            },
        ],
        options: &[
            CommandOption {
                flag: "--as-agent",
                value: None,
                summary: "Attribute the removal to the agent behind CURVED_AGENT_TOKEN; excludes --actor and --agent",
            },
            CommandOption {
                flag: "--actor",
                value: Some("<agent|human|git|system>"),
                summary: "Actor recorded on the event",
            },
            CommandOption {
                flag: "--agent",
                value: Some("<name>"),
                summary: "Agent name for an agent actor",
            },
        ],
    },
    CommandHelp {
        path: &["issue", "spec"],
        summary: "Mark an issue as a spec",
        synopsis: "issue spec <KEY>",
        description: Some(
            "Marks a human-owned spec. Marking from Backlog moves it to Todo in the same transaction; in-review issues must move first. Agents cannot mark, move, or claim a spec.",
        ),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Issue key",
        }],
        options: &[],
    },
    CommandHelp {
        path: &["issue", "unspec"],
        summary: "Unmark an issue as a spec",
        synopsis: "issue unspec <KEY>",
        description: Some("Clears the spec flag and leaves the status unchanged. Humans only."),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Issue key",
        }],
        options: &[],
    },
    CommandHelp {
        path: &["issue", "show"],
        summary: "Show one issue with its event timeline",
        synopsis: "issue show <KEY> [--as-agent]",
        description: Some(
            "Prints the issue, its spec flag, children, labels, blocks, blocked_by, and its timeline in ascending event order. `--as-agent` resolves allowed transitions relative to the agent behind `CURVED_AGENT_TOKEN`.",
        ),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Issue key",
        }],
        options: &[CommandOption {
            flag: "--as-agent",
            value: None,
            summary: "Resolve allowed transitions relative to the agent behind CURVED_AGENT_TOKEN",
        }],
    },
    CommandHelp {
        path: &["issue", "move"],
        summary: "Move an issue to a new status",
        synopsis: "issue move <KEY> <status> [--body <text>] [--actor <agent|human|git|system>] [--agent <name>]",
        description: Some("Moves an issue along a legal edge for the given actor."),
        arguments: &[
            CommandArgument {
                name: "KEY",
                required: true,
                summary: "Issue key",
            },
            CommandArgument {
                name: "status",
                required: true,
                summary: "Target status; the move must be a legal edge for the actor",
            },
        ],
        options: &[
            CommandOption {
                flag: "--body",
                value: Some("<text>"),
                summary: "Event body recorded with the move",
            },
            CommandOption {
                flag: "--actor",
                value: Some("<agent|human|git|system>"),
                summary: "Actor recorded on the event",
            },
            CommandOption {
                flag: "--agent",
                value: Some("<name>"),
                summary: "Agent name for an agent actor",
            },
        ],
    },
    CommandHelp {
        path: &["feature"],
        summary: "Plan and track a project's numbered features",
        synopsis: "feature <subcommand>",
        description: Some(
            "Manage a project's numbered feature plan, F1, F2, and so on. Features are planned by humans and moved by humans only; every project numbers its own list.",
        ),
        arguments: &[],
        options: &[],
    },
    CommandHelp {
        path: &["feature", "add"],
        summary: "Add a feature to a project's plan",
        synopsis: "feature add <PROJECT> <title...> [--description <text>] [--as-agent]",
        description: Some(
            "Adds the next numbered feature in `planned`. Runs as the human actor by default; `--as-agent` records the agent behind `CURVED_AGENT_TOKEN`.",
        ),
        arguments: &[
            CommandArgument {
                name: "PROJECT",
                required: true,
                summary: "Project key",
            },
            CommandArgument {
                name: "title...",
                required: true,
                summary: "Feature title; the remaining words are joined with spaces",
            },
        ],
        options: &[
            CommandOption {
                flag: "--description",
                value: Some("<text>"),
                summary: "Set the description",
            },
            CommandOption {
                flag: "--as-agent",
                value: None,
                summary: "Record the agent behind CURVED_AGENT_TOKEN as the creator",
            },
        ],
    },
    CommandHelp {
        path: &["feature", "list"],
        summary: "List a project's features in number order",
        synopsis: "feature list <PROJECT> [--status <planned|in_progress|done>]",
        description: Some(
            "Lists a project's features in number order; each row is the number, status, and title. `--json` prints the mapped feature array.",
        ),
        arguments: &[CommandArgument {
            name: "PROJECT",
            required: true,
            summary: "Project key",
        }],
        options: &[CommandOption {
            flag: "--status",
            value: Some("<planned|in_progress|done>"),
            summary: "Only list features in this status",
        }],
    },
    CommandHelp {
        path: &["feature", "move"],
        summary: "Move a feature to a new status",
        synopsis: "feature move <PROJECT> <number> <status>",
        description: Some(
            "Moves a feature along a legal edge: `planned` <-> `in_progress` and `in_progress` <-> `done`. Humans only.",
        ),
        arguments: &[
            CommandArgument {
                name: "PROJECT",
                required: true,
                summary: "Project key",
            },
            CommandArgument {
                name: "number",
                required: true,
                summary: "Feature number, for example 1",
            },
            CommandArgument {
                name: "status",
                required: true,
                summary: "Target status; the move must be a legal edge",
            },
        ],
        options: &[],
    },
    CommandHelp {
        path: &["agent"],
        summary: "Create agents",
        synopsis: "agent <subcommand>",
        description: Some("Manage agent identities and their tokens."),
        arguments: &[],
        options: &[],
    },
    CommandHelp {
        path: &["agent", "add"],
        summary: "Create an agent and print its token once",
        synopsis: "agent add <name>",
        description: Some(
            "Creates an agent; prints its `crv_` token once, and only the SHA-256 hash is stored.",
        ),
        arguments: &[CommandArgument {
            name: "name",
            required: true,
            summary: "Agent name",
        }],
        options: &[],
    },
    CommandHelp {
        path: &["ready"],
        summary: "List ready issues, plus the agent's active claims",
        synopsis: "ready [PROJECT] [--human]",
        description: Some(
            "Lists unblocked `todo` issues by priority then number, with the caller's active claims (one per project). Requires `CURVED_AGENT_TOKEN` unless `--human` is passed.",
        ),
        arguments: &[CommandArgument {
            name: "PROJECT",
            required: false,
            summary: "Project key to scope the list",
        }],
        options: &[CommandOption {
            flag: "--human",
            value: None,
            summary: "List as the human actor instead of the agent",
        }],
    },
    CommandHelp {
        path: &["claim"],
        summary: "Claim the next ready issue for the agent",
        synopsis: "claim [PROJECT]",
        description: Some(
            "Claims the next ready issue with `for update skip locked`. Requires `CURVED_AGENT_TOKEN`.",
        ),
        arguments: &[CommandArgument {
            name: "PROJECT",
            required: false,
            summary: "Project key to scope the claim",
        }],
        options: &[],
    },
    CommandHelp {
        path: &["review"],
        summary: "Submit a claimed issue for review",
        synopsis: "review <KEY> <summary...>",
        description: Some("Submits a claimed issue for review. Requires `CURVED_AGENT_TOKEN`."),
        arguments: &[
            CommandArgument {
                name: "KEY",
                required: true,
                summary: "Issue key",
            },
            CommandArgument {
                name: "summary...",
                required: true,
                summary: "Review summary; the remaining words are joined with spaces",
            },
        ],
        options: &[],
    },
    CommandHelp {
        path: &["release"],
        summary: "Return a claimed issue to the ready backlog",
        synopsis: "release <KEY>",
        description: Some("Releases the claim. Requires `CURVED_AGENT_TOKEN`."),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Issue key",
        }],
        options: &[],
    },
    CommandHelp {
        path: &["git-branch"],
        summary: "Print the git branch name for an issue",
        synopsis: "git-branch <KEY>",
        description: Some(
            "Prints the canonical issue key plus a slug of its title as the git branch name.",
        ),
        arguments: &[CommandArgument {
            name: "KEY",
            required: true,
            summary: "Issue key",
        }],
        options: &[],
    },
    CommandHelp {
        path: &["help"],
        summary: "Show help for a command",
        synopsis: "help [<command>...]",
        description: Some(
            "Prints the top-level usage, or the help for one command path such as `help issue move`.",
        ),
        arguments: &[CommandArgument {
            name: "command...",
            required: false,
            summary: "Command path to describe",
        }],
        options: &[],
    },
];

/// Returns the command registered at `path`, or None.
pub fn find_command(path: &[&str]) -> Option<&'static CommandHelp> {
    COMMANDS.iter().find(|command| {
        command.path.len() == path.len()
            && command
                .path
                .iter()
                .zip(path)
                .all(|(left, right)| left == right)
    })
}

/// True when `path` names a command that has subcommands.
pub fn has_subcommands(path: &[&str]) -> bool {
    COMMANDS.iter().any(|command| {
        command.path.len() == path.len() + 1
            && path
                .iter()
                .zip(command.path)
                .all(|(left, right)| left == right)
    })
}

fn subcommands_of(path: &[&str]) -> Vec<&'static CommandHelp> {
    COMMANDS
        .iter()
        .filter(|command| {
            command.path.len() == path.len() + 1
                && path
                    .iter()
                    .zip(command.path)
                    .all(|(left, right)| left == right)
        })
        .collect()
}

fn render_option_flag(option: &CommandOption) -> String {
    match option.value {
        None => option.flag.to_string(),
        Some(value) => format!("{} {}", option.flag, value),
    }
}

fn render_argument_name(argument: &CommandArgument) -> String {
    if argument.required {
        format!("<{}>", argument.name)
    } else {
        format!("[{}]", argument.name)
    }
}

/// A two-column list row, wrapping the summary onto its own line when long.
fn list_row(lines: &mut Vec<String>, synopsis: &str, summary: &str) {
    if synopsis.len() <= SUMMARY_COLUMN - 2 {
        lines.push(format!(
            "  {:<width$}{}",
            synopsis,
            summary,
            width = SUMMARY_COLUMN - 2
        ));
    } else {
        lines.push(format!("  {synopsis}"));
        lines.push(format!("{}{}", " ".repeat(SUMMARY_COLUMN), summary));
    }
}

/// The top-level usage block, printed by bare `curved help` and usage errors.
pub fn render_usage() -> String {
    let mut lines = vec![
        "Usage: curved <command> [options]".to_string(),
        String::new(),
        "Commands:".to_string(),
    ];
    for command in COMMANDS {
        if command.path.is_empty() || has_subcommands(command.path) {
            continue;
        }
        list_row(&mut lines, command.synopsis, command.summary);
    }
    lines.push(String::new());
    lines.push(
        "Agent commands (ready, claim, review, release, issue block) read the agent".to_string(),
    );
    lines.push("token from CURVED_AGENT_TOKEN.".to_string());
    lines.push(String::new());
    lines.push("Options:".to_string());
    for option in GLOBAL_OPTIONS {
        list_row(&mut lines, &render_option_flag(option), option.summary);
    }
    lines.push(String::new());
    lines.push(format!("Documentation: {DOCS_PATH}"));
    lines.push(String::new());
    lines.join("\n")
}

/// Help for one command: synopsis, arguments, flags, subcommands, and docs.
pub fn render_command_help(command: &CommandHelp) -> String {
    let mut lines = vec![format!("Usage: curved {}", command.synopsis)];
    if let Some(description) = command.description {
        lines.push(String::new());
        lines.push(description.to_string());
    }

    if !command.arguments.is_empty() {
        let width = command
            .arguments
            .iter()
            .map(|argument| render_argument_name(argument).len())
            .max()
            .unwrap_or(0);
        lines.push(String::new());
        lines.push("Arguments:".to_string());
        for argument in command.arguments {
            let label = render_argument_name(argument);
            let requirement = if argument.required {
                "required"
            } else {
                "optional"
            };
            lines.push(format!(
                "  {:<width$}  {}  {}",
                label,
                requirement,
                argument.summary,
                width = width
            ));
        }
    }

    let mut options: Vec<&CommandOption> = command.options.iter().collect();
    options.extend(GLOBAL_OPTIONS.iter());
    let option_width = options
        .iter()
        .map(|option| render_option_flag(option).len())
        .max()
        .unwrap_or(0);
    lines.push(String::new());
    lines.push("Options:".to_string());
    for option in &options {
        lines.push(format!(
            "  {:<width$}  {}",
            render_option_flag(option),
            option.summary,
            width = option_width
        ));
    }

    let children = subcommands_of(command.path);
    if !children.is_empty() {
        lines.push(String::new());
        lines.push("Subcommands:".to_string());
        for child in children {
            list_row(&mut lines, child.synopsis, child.summary);
        }
    }

    lines.push(String::new());
    lines.push(format!("Documentation: {DOCS_PATH}"));
    lines.push(String::new());
    lines.join("\n")
}
