import { beforeEach, describe, expect, it } from "vitest";
import { EMPTY, useCompose } from "./store";

const get = (key: string) => useCompose.getState().byKey.get(key) ?? EMPTY;

describe("useCompose (plan-24)", () => {
  beforeEach(() => useCompose.setState({ byKey: new Map() }));

  it("keeps a draft per pane", () => {
    const s = useCompose.getState();
    s.setDraft("a", "first");
    s.setDraft("b", "second");
    expect(get("a").draft).toBe("first");
    expect(get("b").draft).toBe("second");
  });

  it("a draft survives hiding and showing the bar", () => {
    const s = useCompose.getState();
    s.setDraft("a", "half a thought");
    s.setOverride("a", "hidden");
    s.setOverride("a", "shown");
    expect(get("a")).toEqual({ draft: "half a thought", override: "shown", lastFocus: "term" });
  });

  it("is dropped when the pane closes", () => {
    const s = useCompose.getState();
    s.setDraft("a", "x");
    s.setLastFocus("a", "bar");
    s.drop("a");
    expect(useCompose.getState().byKey.has("a")).toBe(false);
    expect(get("a")).toEqual(EMPTY);
  });

  it("a write that changes nothing keeps the same map", () => {
    const s = useCompose.getState();
    s.setDraft("a", "x");
    const before = useCompose.getState().byKey;
    s.setDraft("a", "x");
    expect(useCompose.getState().byKey).toBe(before);
  });
});
