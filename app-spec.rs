// Agent Manager as the updater (dg-update) and the packager (dg-dist) know
// it. Included by the app and by xtask. Installed copies look for these
// names: see "The contract with installed copies" in the dg-app-kit README
// before changing any of them.
dg_update::app_spec! {
    name: "agent-manager",
    env: "AGENT_MANAGER",
    bundle: "agent-manager.app",
    inno_app_id: "{18702849-ADBC-498B-9AB8-F4A9A095B592}",
}
