export function assertContractOutputShape(result, expect) {
  expect(typeof result.json.ok === "boolean", "expected boolean ok field", result.json);
  expect(result.json.ok === (result.status === 0), "expected ok field to match process status", {
    status: result.status,
    ok: result.json.ok,
    issues: result.json.issues
  });
  expect(Number.isInteger(result.json.issueCount), "expected integer issueCount", result.json);
  expect(Array.isArray(result.json.issues), "expected issues array", result.json);
  expect(result.json.issueCount === result.json.issues.length, "expected issueCount to match issues length", result.json);
  for (const issue of result.json.issues) {
    expect(issue !== null && typeof issue === "object" && !Array.isArray(issue), "expected issue object", { issue });
    expect(typeof issue.code === "string" && issue.code.length > 0, "expected non-empty issue code", { issue });
    expect(typeof issue.message === "string" && issue.message.length > 0, "expected non-empty issue message", { issue });
  }
  if (result.json.warningCount !== undefined || result.json.warnings !== undefined) {
    expect(Number.isInteger(result.json.warningCount), "expected integer warningCount", result.json);
    expect(Array.isArray(result.json.warnings), "expected warnings array", result.json);
    expect(result.json.warningCount === result.json.warnings.length, "expected warningCount to match warnings length", result.json);
    for (const warning of result.json.warnings) {
      expect(warning !== null && typeof warning === "object" && !Array.isArray(warning), "expected warning object", { warning });
      expect(typeof warning.code === "string" && warning.code.length > 0, "expected non-empty warning code", { warning });
      expect(typeof warning.message === "string" && warning.message.length > 0, "expected non-empty warning message", { warning });
    }
  }
  if (result.json.nextActionCount !== undefined || result.json.nextActions !== undefined) {
    expect(Number.isInteger(result.json.nextActionCount), "expected integer nextActionCount", result.json);
    expect(Array.isArray(result.json.nextActions), "expected nextActions array", result.json);
    expect(result.json.nextActionCount === result.json.nextActions.length, "expected nextActionCount to match nextActions length", result.json);
    for (const nextAction of result.json.nextActions) {
      expect(nextAction !== null && typeof nextAction === "object" && !Array.isArray(nextAction), "expected nextAction object", { nextAction });
      expect(typeof nextAction.action === "string" && nextAction.action.length > 0, "expected non-empty nextAction action", { nextAction });
      expect(typeof nextAction.command === "string" && nextAction.command.length > 0, "expected non-empty nextAction command", { nextAction });
      expect(typeof nextAction.reason === "string" && nextAction.reason.length > 0, "expected non-empty nextAction reason", { nextAction });
    }
  }
}
