//! Connecting an oMLX cluster from `/provider` (D122): choosing the head
//! when this Mac's files don't say, finding a route to it, confirming a
//! new address once before its key goes there, and offering the ssh tunnel
//! Telchar starts when nothing answers.

use super::app::{Modal, Pick, PickItem, Picker};
use super::bridge::Ev;
use super::Runner;
use telchar_core::providers::omlx_cluster::{self as cluster, Needs, Peer, Role, Route, Source};

/// What a cluster question waits on.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// Whether the key may go to this route's address.
    Send(Route, Source),
    /// Whether Telchar may start its ssh tunnel to this head.
    Tunnel(Peer),
}

/// The head picker: the peers by name, the saved one marked.
pub fn head_picker(peers: &[Peer], saved: Option<&str>) -> Picker {
    let items = peers
        .iter()
        .map(|p| PickItem {
            id: p.id.clone(),
            label: p.name.clone(),
            detail: match p.addrs.first() {
                Some(a) => format!("last seen at {a}"),
                None => "no address recorded".into(),
            },
            current: saved == Some(p.id.as_str()),
        })
        .collect();
    let mut picker = Picker::new(
        Pick::ClusterHead,
        "Which Mac is the oMLX cluster's head?",
        items,
    );
    picker.footer = Some("This Mac's cluster files don't say; the choice is saved.".into());
    picker
}

/// A yes/no question, No first.
pub fn confirm_picker(title: &str, yes: &str, footer: Option<String>) -> Picker {
    let items = vec![
        PickItem {
            id: "no".into(),
            label: "No".into(),
            detail: "nothing is sent".into(),
            current: true,
        },
        PickItem {
            id: "yes".into(),
            label: "Yes".into(),
            detail: yes.into(),
            current: false,
        },
    ];
    let mut picker = Picker::new(Pick::ClusterConfirm, title, items);
    picker.filterable = false;
    picker.footer = footer;
    picker
}

/// The confirmation of a route's address before the key goes there.
pub fn send_picker(route: &Route, source: Source) -> Picker {
    let full = cluster::confirm_text(route, source);
    let title = format!(
        "Send the cluster's key to {} (the head, {})?",
        route.at, route.head.name
    );
    let footer = full
        .strip_prefix(&title)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    confirm_picker(
        &title,
        "send it, and remember this address",
        footer.map(str::to_string),
    )
}

/// The offer of Telchar's own tunnel.
pub fn tunnel_picker(head: &Peer) -> Picker {
    confirm_picker(
        &format!("Start an ssh tunnel to the head ({})?", head.name),
        "start it now and when needed",
        Some(cluster::tunnel_text(head)),
    )
}

impl Runner {
    /// Choosing the oMLX cluster row: its head, then a route to it.
    pub(super) fn connect_cluster(&mut self) {
        if cluster::configured_base(&self.loaded.config).is_some() {
            self.connect_local(cluster::ID);
            return;
        }
        // A 507 cast doubt on a head no deployment file named: the peers
        // are offered again (D122).
        if let Some(peers) = cluster::rechoose(&self.loaded.config) {
            let saved = cluster::saved_head(&self.loaded.config);
            self.app
                .open(Modal::Picker(head_picker(&peers, saved.as_deref())));
            return;
        }
        let role = cluster::detect(&self.loaded.config);
        match role {
            Role::Choose(peers) => {
                let saved = cluster::saved_head(&self.loaded.config);
                self.app
                    .open(Modal::Picker(head_picker(&peers, saved.as_deref())));
            }
            Role::Worker(head, source) => self.find_cluster_route(head, source),
            Role::Head => self.app.error(format!(
                "this Mac is the cluster's head: choose {}",
                cluster::HEAD_ROW
            )),
            Role::Outside(why) => self.app.error(format!("{}: {why}", cluster::NAME)),
        }
    }

    fn find_cluster_route(&mut self, head: Peer, source: Source) {
        self.app
            .notice(format!("Looking for the cluster's head, {}…", head.name));
        self.connecting += 1;
        let cfg = self.loaded.config.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let r = cluster::route_to(&cfg, &cluster::Places::real(), head, source).await;
            let _ = tx.send(Ev::ClusterRoute(Box::new(r)));
        });
    }

    /// What looking for the head found.
    pub(super) fn cluster_routed(&mut self, r: Result<Route, Needs>) {
        self.connecting = self.connecting.saturating_sub(1);
        match r {
            Ok(route) => {
                self.app.notice(format!(
                    "{}: the head ({}) answers at {}",
                    cluster::NAME,
                    route.head.name,
                    route.at
                ));
                self.connect_cluster_at(&route);
            }
            Err(Needs::Confirm(route, source)) => {
                self.app.open(Modal::Picker(send_picker(&route, source)));
                self.cluster_ask = Some(Ask::Send(*route, source));
            }
            Err(Needs::Blocked(head, b)) => {
                self.app
                    .error(format!("{}: {}", cluster::NAME, b.message(&head)));
                if cluster::Places::real().ssh.is_some() && !head.addrs.is_empty() {
                    self.app.open(Modal::Picker(tunnel_picker(&head)));
                    self.cluster_ask = Some(Ask::Tunnel(*head));
                }
            }
            Err(Needs::ChooseHead(peers)) => {
                let saved = cluster::saved_head(&self.loaded.config);
                self.app
                    .open(Modal::Picker(head_picker(&peers, saved.as_deref())));
            }
            Err(n) => self.app.error(n.message()),
        }
        if self.connecting == 0 {
            super::local_host::hand_over_pastes(
                &mut self.app,
                std::mem::take(&mut self.held_pastes),
            );
        }
    }

    /// Ask the head at a route the key may go to for its models.
    fn connect_cluster_at(&mut self, route: &Route) {
        match cluster::use_route(&self.loaded.config, route) {
            Ok(base) => self.connect_local_at(cluster::ID, &base),
            Err(_) => self
                .app
                .error(format!("{}: {} isn't confirmed", cluster::NAME, route.at)),
        }
    }

    /// The head was chosen in the head picker.
    pub(super) fn cluster_head_picked(&mut self, id: &str) {
        if !cluster::valid_node_id(id) {
            return;
        }
        self.remember_cluster_head(id);
        cluster::clear_doubt();
        cluster::forget_route();
        self.connect_cluster();
    }

    /// Save the head's id, in this run and in the global config.
    fn remember_cluster_head(&mut self, id: &str) {
        self.loaded
            .config
            .providers
            .entry(cluster::ID.to_string())
            .or_default()
            .settings
            .plugin
            .head = Some(id.to_string());
        if let Err(e) = cluster::save_head(&telchar_core::paths::config_dir(), id) {
            self.app
                .error(format!("{}: could not save the head: {e:#}", cluster::NAME));
        }
    }

    /// The answer to a cluster question.
    pub(super) fn cluster_confirm_picked(&mut self, id: &str) {
        let Some(ask) = self.cluster_ask.take() else {
            return;
        };
        if id != "yes" {
            self.app
                .notice(format!("{}: nothing was sent.", cluster::NAME));
            return;
        }
        match ask {
            Ask::Send(route, source) => {
                let dir = telchar_core::paths::config_dir();
                if let Err(e) = cluster::save_vouched(&dir, &route.at) {
                    self.app.error(format!(
                        "{}: could not save {} as confirmed: {e:#}",
                        cluster::NAME,
                        route.at
                    ));
                }
                cluster::vouch_in_memory(&mut self.loaded.config, &route.at);
                if source == Source::Probable {
                    self.remember_cluster_head(&route.head.id);
                }
                self.connect_cluster_at(&route);
            }
            Ask::Tunnel(head) => {
                if let Err(e) = cluster::save_tunnel(&telchar_core::paths::config_dir()) {
                    self.app.error(format!(
                        "{}: could not save the yes to the tunnel: {e:#}",
                        cluster::NAME
                    ));
                }
                self.loaded
                    .config
                    .providers
                    .entry(cluster::ID.to_string())
                    .or_default()
                    .settings
                    .plugin
                    .tunnel = Some(true);
                self.app
                    .notice(format!("Starting an ssh tunnel to {}…", head.name));
                self.connecting += 1;
                let cfg = self.loaded.config.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let r = cluster::own_tunnel(&cfg, &cluster::Places::real(), &head)
                        .await
                        .map_err(|why| Needs::Tunnel(Box::new(head), why));
                    let _ = tx.send(Ev::ClusterRoute(Box::new(r)));
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: &str, name: &str) -> Peer {
        Peer {
            id: id.into(),
            name: name.into(),
            http_port: 8000,
            addrs: vec!["192.0.2.10".parse().unwrap()],
            skipped: vec![],
        }
    }

    /// The confirmation starts on No, names the address and the head, and
    /// says so when the head is only probable.
    #[test]
    fn the_confirmation_starts_on_no_and_names_the_address() {
        let route = Route {
            head: peer("node-a", "head-mac"),
            at: "192.0.2.10:8000".into(),
            via: cluster::Via::Direct,
            tunnel: None,
        };
        let p = send_picker(&route, Source::Probable);
        assert_eq!(p.kind, Pick::ClusterConfirm);
        assert_eq!(
            p.title,
            "Send the cluster's key to 192.0.2.10:8000 (the head, head-mac)?"
        );
        assert_eq!(p.items[p.shown[p.sel]].id, "no", "No is highlighted first");
        assert!(p
            .footer
            .as_deref()
            .unwrap()
            .contains("Telchar thinks head-mac is the head; this Mac has no deployment file"));
        let p = send_picker(&route, Source::Deployment);
        assert!(p.footer.is_none());
    }

    /// The head picker lists the peers by name, the saved one marked.
    #[test]
    fn the_head_picker_lists_peers_by_name() {
        let peers = [peer("node-a", "mac-a"), peer("node-b", "mac-b")];
        let p = head_picker(&peers, Some("node-b"));
        assert_eq!(p.kind, Pick::ClusterHead);
        let labels: Vec<&str> = p.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["mac-a", "mac-b"]);
        assert_eq!(p.items[p.shown[p.sel]].id, "node-b");
    }
}
