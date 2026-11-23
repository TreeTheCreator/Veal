//! Prints the permission flag table as JSON for `scripts/check-agent-flags.mjs`
//! (plan-21 task 5): `cargo run -q -p veal-core --example agent_flags`.

fn main() {
    println!("{}", veal_core::agents::perms::flag_table_json());
}
