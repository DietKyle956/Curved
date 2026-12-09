import { PROJECT_KEY_PATTERN } from "./contract.generated.ts";

// The generated contract owns the project-key format. This is the web's only
// validator, and both project creation surfaces call it.
export function isProjectKey(value: string): boolean {
  return PROJECT_KEY_PATTERN.test(value.trim().toUpperCase());
}
