import { McpServer } from "@modelcontextprotocol/server";
import type { Ports } from "../../application/ports.ts";
import { ServiceError } from "../../domain/errors.ts";
import { authenticateAgent } from "../../application/agents.ts";
import {
  addRelation,
  addRelationInput,
  claimNext,
  claimNextInput,
  comment,
  commentInput,
  createFeature,
  createFeatureInput,
  createIssue,
  createIssueInput,
  getIssue,
  getIssueInput,
  listFeatures,
  listFeaturesInput,
  listReady,
  listReadyInput,
  markBlocked,
  markBlockedInput,
  releaseClaim,
  releaseClaimInput,
  removeRelation,
  removeRelationInput,
  runTool,
  submitForReview,
  submitForReviewInput,
} from "./tools.ts";
import type { ToolDeps } from "./tools.ts";

/**
 * Resolves the agent named by `CURVED_AGENT_TOKEN`. Every tool call goes
 * through this, so a missing or unknown token fails authentication.
 */
export async function resolveAgentFromToken(
  ports: Ports,
  agentToken: string,
): Promise<string> {
  const token = agentToken.trim();
  if (token.length === 0) {
    throw new ServiceError(
      "not_authenticated",
      'no agent token: set CURVED_AGENT_TOKEN to a token created with "node src/composition/cli.ts agent add <name>"',
    );
  }
  const agent = await authenticateAgent(ports, token);
  return agent.name;
}

/** Builds the MCP server with Curved's agent tools registered. */
export function createCurvedMcpServer(deps: ToolDeps): McpServer {
  const server = new McpServer(
    { name: "curved", version: "0.0.0" },
    { capabilities: { tools: {} } },
  );

  server.registerTool(
    "add_relation",
    {
      title: "Add Blocking Relation",
      description:
        "Record that the blocking issue blocks the blocked issue and return the blocked issue. Works on any existing issue in any project; no claim is required.",
      inputSchema: addRelationInput,
    },
    (input) => runTool(() => addRelation(deps, input)),
  );

  server.registerTool(
    "claim_next",
    {
      title: "Claim Next Issue",
      description:
        "Claim the highest-priority ready issue for the authenticated agent and return the issue with its timeline.",
      inputSchema: claimNextInput,
    },
    (input) => runTool(() => claimNext(deps, input)),
  );

  server.registerTool(
    "comment",
    {
      title: "Comment on Issue",
      description: "Append a comment event to an issue.",
      inputSchema: commentInput,
    },
    (input) => runTool(() => comment(deps, input)),
  );

  server.registerTool(
    "create_feature",
    {
      title: "Create Feature",
      description: "Create a planned feature in a project and return it.",
      inputSchema: createFeatureInput,
    },
    (input) => runTool(() => createFeature(deps, input)),
  );

  server.registerTool(
    "create_issue",
    {
      title: "Create Issue",
      description: "Create an issue in a project and return the new issue.",
      inputSchema: createIssueInput,
    },
    (input) => runTool(() => createIssue(deps, input)),
  );

  server.registerTool(
    "get_issue",
    {
      title: "Get Issue",
      description: "Read one issue by key together with its event timeline.",
      inputSchema: getIssueInput,
    },
    (input) => runTool(() => getIssue(deps, input)),
  );

  server.registerTool(
    "list_features",
    {
      title: "List Features",
      description:
        "List a project's numbered features in number order, optionally filtered by status.",
      inputSchema: listFeaturesInput,
    },
    (input) => runTool(() => listFeatures(deps, input)),
  );

  server.registerTool(
    "list_ready",
    {
      title: "List Ready Issues",
      description:
        "List ready issues, optionally for one project, plus the authenticated agent's active claims (one per occupied project).",
      inputSchema: listReadyInput,
    },
    (input) => runTool(() => listReady(deps, input)),
  );

  server.registerTool(
    "mark_blocked",
    {
      title: "Mark Issue Blocked",
      description:
        "Block the authenticated agent's claimed issue with a reason, return it to Todo, and clear the claim.",
      inputSchema: markBlockedInput,
    },
    (input) => runTool(() => markBlocked(deps, input)),
  );

  server.registerTool(
    "release_claim",
    {
      title: "Release Claim",
      description:
        "Release the authenticated agent's claim and return the issue to the ready backlog.",
      inputSchema: releaseClaimInput,
    },
    (input) => runTool(() => releaseClaim(deps, input)),
  );

  server.registerTool(
    "remove_relation",
    {
      title: "Remove Blocking Relation",
      description:
        "Remove the blocking relation from the blocking issue to the blocked issue and return the blocked issue.",
      inputSchema: removeRelationInput,
    },
    (input) => runTool(() => removeRelation(deps, input)),
  );

  server.registerTool(
    "submit_for_review",
    {
      title: "Submit for Review",
      description:
        "Submit the authenticated agent's claimed issue for review with a summary.",
      inputSchema: submitForReviewInput,
    },
    (input) => runTool(() => submitForReview(deps, input)),
  );

  return server;
}
