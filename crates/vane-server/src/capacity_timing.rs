//! Loopback capacity fixture only. The client, proxy and core use independent monotonic clocks.
use axum::{extract::Request, middleware::Next, response::Response};
use std::{cell::Cell, time::Instant};

const HEADER: &str = "x-vane-capacity-us";

#[derive(Default, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Stages {
    pub proxy: u64,
    pub core_rpc: u64,
    pub core: u64,
    pub pool: u64,
    pub lookup: u64,
    pub link_wait: u64,
    pub lookups: u32,
}
tokio::task_local! { static CURRENT: Cell<Stages>; }

fn micros(start: Instant) -> u64 {
    start.elapsed().as_micros() as u64
}
fn update(f: impl FnOnce(&mut Stages)) {
    let _ = CURRENT.try_with(|cell| {
        let mut stages = cell.get();
        f(&mut stages);
        cell.set(stages);
    });
}

pub(crate) fn lookup(start: Instant, acquired: Instant) {
    update(|s| {
        s.pool += acquired.duration_since(start).as_micros() as u64;
        s.lookup += micros(acquired);
        s.lookups += 1;
    });
}
pub(crate) fn link_wait(start: Instant) {
    update(|s| s.link_wait += micros(start));
}
pub fn read(headers: &axum::http::HeaderMap) -> Option<Stages> {
    serde_json::from_slice(headers.get(HEADER)?.as_bytes()).ok()
}
pub(crate) fn rpc(start: Instant, headers: &axum::http::HeaderMap) {
    if let Some(core) = read(headers) {
        update(|s| {
            s.core_rpc += micros(start);
            s.core += core.core;
            s.pool += core.pool;
            s.lookup += core.lookup;
            s.lookups += core.lookups;
            s.link_wait += core.link_wait;
        });
    }
}

pub async fn measure(request: Request, next: Next) -> Response {
    let core = request.uri().path() == "/internal/v1/proxy/resolve";
    let start = Instant::now();
    CURRENT
        .scope(Cell::default(), async {
            let mut response = next.run(request).await;
            let mut stages = CURRENT.with(Cell::get);
            if core {
                stages.core = micros(start);
            } else {
                stages.proxy = micros(start);
            }
            if let Ok(value) = serde_json::to_string(&stages)
                && let Ok(header) = value.parse()
            {
                response.headers_mut().insert(HEADER, header);
            }
            response
        })
        .await
}
