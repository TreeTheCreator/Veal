// Flag drift (plan-21 section 8): for each agent kind installed here, run
// `<kind> --help` and check that every permission flag Veal reads or passes
// for it is still there. Kinds not installed are skipped with a note.
// Usage: node scripts/check-agent-flags.mjs [--kind claude]
// Exits 1 on a mismatch; release.mjs runs it before building.
import { execFileSync, spawnSync } from "node:child_process";

const args = process.argv.slice(2);
const only = args.includes("--kind") ? args[args.indexOf("--kind") + 1] : null;

const table = JSON.parse(
  execFileSync("cargo", ["run", "-q", "-p", "veal-core", "--example", "agent_flags", "--manifest-path", "src-tauri/Cargo.toml"], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
  }),
);

const win = process.platform === "win32";

function installed(kind) {
  try {
    execFileSync(win ? "where.exe" : "which", [kind], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

function help(kind) {
  // npm agents are .cmd shims on Windows and need a shell to start. Some
  // print help to stderr, or exit non-zero after printing it: read both.
  // `kind` comes from Veal's own table, so one command string is safe.
  const r = spawnSync(`${kind} --help`, { encoding: "utf8", shell: true, timeout: 30_000, env: { ...process.env, NO_COLOR: "1" } });
  return `${r.stdout ?? ""}${r.stderr ?? ""}`;
}

/** Whether `flag` appears in `text` as a whole option, not inside a longer one. */
function mentions(text, flag) {
  const esc = flag.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`(^|[\\s,\\[(])${esc}(?![\\w-])`, "m").test(text);
}

let bad = 0;
for (const row of table) {
  if (only && row.kind !== only) continue;
  if (row.flags.length === 0) {
    console.log(`${row.kind}: no permission flags in the table`);
    continue;
  }
  if (!installed(row.kind)) {
    console.log(`${row.kind}: not installed here, skipped${row.verified ? "" : " (never checked)"}`);
    continue;
  }
  const text = help(row.kind);
  if (!text.trim()) {
    console.log(`${row.kind}: --help printed nothing`);
    bad++;
    continue;
  }
  const missing = row.flags.filter((f) => !mentions(text, f));
  if (missing.length) {
    console.log(`${row.kind}: --help no longer lists ${missing.join(", ")}; update core/src/agents/perms.rs`);
    bad++;
  } else {
    console.log(`${row.kind}: ok (${row.flags.join(" ")})${row.verified ? "" : " — mark it verified in perms.rs"}`);
  }
}
if (bad) {
  console.error(`check-agent-flags: ${bad} kind(s) disagree with the table`);
  process.exit(1);
}
