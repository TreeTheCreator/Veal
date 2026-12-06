import { beforeEach, describe, expect, it } from "vitest";
import { selectComments, useReview } from "./store";

const s = () => useReview.getState();

describe("review comments", () => {
  beforeEach(() => useReview.setState({ comments: new Map(), picked: null }));

  it("are kept per folder, however the path is spelled", () => {
    s().add("C:\\code\\veal", { path: "a.ts", line: 1, code: "x", text: "one" });
    s().add("c:/code/veal/", { path: "a.ts", line: 2, code: "y", text: "two" });
    s().add("C:\\other", { path: "b.ts", line: 1, code: "z", text: "three" });
    expect(selectComments("C:\\code\\veal")(s()).map((c) => c.text)).toEqual(["one", "two"]);
    expect(selectComments("C:\\other")(s())).toHaveLength(1);
    expect(selectComments(null)(s())).toEqual([]);
  });

  it("go one at a time or all together", () => {
    s().add("C:\\r", { path: "a", line: 1, code: "", text: "one" });
    s().add("C:\\r", { path: "a", line: 2, code: "", text: "two" });
    const [first] = selectComments("C:\\r")(s());
    s().remove("C:\\r", first.id);
    expect(selectComments("C:\\r")(s()).map((c) => c.text)).toEqual(["two"]);
    s().clear("C:\\r");
    expect(selectComments("C:\\r")(s())).toEqual([]);
  });

  it("an empty list is the same array each time, for React", () => {
    expect(selectComments("C:\\none")(s())).toBe(selectComments("C:\\none")(s()));
  });
});
