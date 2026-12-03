# Local changes to service-manager 0.11.0

Source: the published 0.11.0 crate, licensed under MIT OR Apache-2.0 (see LICENSE-MIT and
LICENSE-APACHE).

`ScServiceManager::status` matched the `STATE` label of `sc query`, which `sc.exe` localizes
("Состояние" on Russian Windows). On non-English Windows every service read as stopped, so
`nyanpasu-service start` called `sc start` on a running service and failed with 1056.
The status now matches the unlocalized value `4  RUNNING` on any line (`sc_query_is_running`).
Nothing else is changed.

Upstream: https://github.com/chipsenkbeil/service-manager-rs/pull/54. Drop this directory and
the `[patch.crates-io]` entry once a release containing it is available.
