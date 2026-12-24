//! Dedicated media-server listeners follow the validated routing snapshot.
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};
use vane_proxy::ProxyState;

struct Listener {
    stop: watch::Sender<bool>,
    handle: JoinHandle<()>,
}
pub struct ListenerManager {
    proxy: Arc<ProxyState>,
    interface: IpAddr,
    shared_port: u16,
    reserved: BTreeSet<u16>,
    listeners: BTreeMap<u16, Listener>,
    failed: BTreeSet<u16>,
}
impl ListenerManager {
    pub fn new(
        proxy: Arc<ProxyState>,
        interface: IpAddr,
        shared_port: u16,
        reserved: impl IntoIterator<Item = u16>,
    ) -> Self {
        Self {
            proxy,
            interface,
            shared_port,
            reserved: reserved.into_iter().collect(),
            listeners: BTreeMap::new(),
            failed: BTreeSet::new(),
        }
    }
    pub fn bound_ports(&self) -> Vec<u16> {
        self.listeners.keys().copied().collect()
    }
    pub async fn reconcile(&mut self) {
        let desired: BTreeSet<_> = self
            .proxy
            .servers()
            .servers()
            .iter()
            .filter_map(|s| s.listen_port)
            .filter(|p| *p != self.shared_port)
            .collect();
        self.failed.retain(|p| desired.contains(p));
        let removed: Vec<_> = self
            .listeners
            .keys()
            .filter(|p| !desired.contains(p))
            .copied()
            .collect();
        for port in removed {
            if let Some(mut listener) = self.listeners.remove(&port) {
                let _ = listener.stop.send(true);
                if tokio::time::timeout(Duration::from_secs(5), &mut listener.handle)
                    .await
                    .is_err()
                {
                    listener.handle.abort();
                }
                tracing::info!(port, "dedicated media listener stopped");
            }
        }
        self.listeners.retain(|_, l| !l.handle.is_finished());
        for port in desired {
            if self.listeners.contains_key(&port) {
                continue;
            }
            if self.reserved.contains(&port) {
                if self.failed.insert(port) {
                    tracing::error!(
                        port,
                        "dedicated media port conflicts with a reserved listener"
                    );
                }
                continue;
            }
            let listener = match TcpListener::bind(SocketAddr::new(self.interface, port)).await {
                Ok(listener) => listener,
                Err(_) => {
                    if self.failed.insert(port) {
                        tracing::error!(
                            port,
                            "dedicated media port could not bind; retrying in background"
                        );
                    }
                    continue;
                }
            };
            self.failed.remove(&port);
            let (stop, mut stopped) = watch::channel(false);
            let router = self.proxy.proxy_router(port);
            let handle = tokio::spawn(async move {
                if axum::serve(
                    listener,
                    router.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .with_graceful_shutdown(async move {
                    let _ = stopped.changed().await;
                })
                .await
                .is_err()
                {
                    tracing::error!(port, "dedicated media listener stopped unexpectedly");
                }
            });
            self.listeners.insert(port, Listener { stop, handle });
            tracing::info!(port, "dedicated media listener bound");
        }
    }
    pub fn spawn(mut self, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let mut changed = self.proxy.subscribe_routes();
        tokio::spawn(async move {
            loop {
                if *shutdown.borrow() {
                    break;
                }
                self.reconcile().await;
                tokio::select! {
                    _=shutdown.changed()=>break,
                    _=changed.changed()=>{},
                    // Route changes wake us directly. Retry failed binds promptly,
                    // but an empty listener set needs no periodic inspection.
                    _=tokio::time::sleep(Duration::from_secs(5)),
                        if !self.listeners.is_empty() || !self.failed.is_empty() => {},
                }
            }
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            for listener in self.listeners.values() {
                let _ = listener.stop.send(true);
            }
            for listener in self.listeners.values_mut() {
                if tokio::time::timeout_at(deadline, &mut listener.handle)
                    .await
                    .is_err()
                {
                    listener.handle.abort();
                }
            }
        })
    }
}
impl Drop for ListenerManager {
    fn drop(&mut self) {
        for listener in self.listeners.values() {
            let _ = listener.stop.send(true);
            listener.handle.abort();
        }
    }
}
