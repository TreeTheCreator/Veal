import { describe, expect, it } from "vitest";
import { taskFromTitle } from "./titles";

describe("taskFromTitle", () => {
  it("keeps a task and drops the spinner", () => {
    expect(taskFromTitle("✳ Fix sidebar scrolling")).toBe("Fix sidebar scrolling");
    expect(taskFromTitle("⠂ Add agents list")).toBe("Add agents list");
  });
  it("ignores program names and shell titles", () => {
    expect(taskFromTitle("✳ Claude Code")).toBeNull();
    expect(taskFromTitle("C:\\WINDOWS\\System32\\pwsh.exe")).toBeNull();
    expect(taskFromTitle("~/veal")).toBeNull();
    expect(taskFromTitle("")).toBeNull();
  });
});
