// Each pane's width in columns, as its terminal last fitted: the placement
// rule for an agent's child pane reads its parent's (plan-21 section 7).
const cols = new Map<number, number>();

export function setPaneCols(paneId: number, n: number): void {
  cols.set(paneId, n);
}

export function dropPaneCols(paneId: number): void {
  cols.delete(paneId);
}

export function paneCols(paneId: number): number | undefined {
  return cols.get(paneId);
}
