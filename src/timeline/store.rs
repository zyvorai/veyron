// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Where chunks live: one ConfigMap per chunk, `veyron-timeline-<seq>`, label
//! `veyron.io/type=timeline`, the chunk as JSON under `chunk.json`.

use super::Chunk;

pub const TYPE_LABEL_VALUE: &str = "timeline";
pub const NAME_PREFIX: &str = "veyron-timeline-";
pub const KEY: &str = "chunk.json";

pub fn chunk_name(seq: u64) -> String {
    format!("{NAME_PREFIX}{seq:010}")
}

/// A chunk store. Tests use an in-memory one.
pub trait Store {
    /// Every chunk, oldest first. A chunk that cannot be parsed is skipped, not fatal.
    fn load(&self) -> impl std::future::Future<Output = Result<Vec<Chunk>, String>> + Send;
    fn save(&self, chunk: &Chunk) -> impl std::future::Future<Output = Result<(), String>> + Send;
    fn remove(&self, seq: u64) -> impl std::future::Future<Output = Result<(), String>> + Send;
}

#[cfg(feature = "web")]
pub use kube_store::KubeStore;

#[cfg(feature = "web")]
mod kube_store {
    use super::*;
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};
    use std::collections::BTreeMap;

    #[derive(Clone)]
    pub struct KubeStore {
        client: kube::Client,
        namespace: String,
    }

    impl KubeStore {
        pub fn new(client: kube::Client, namespace: impl Into<String>) -> Self {
            Self {
                client,
                namespace: namespace.into(),
            }
        }

        fn api(&self) -> Api<ConfigMap> {
            Api::namespaced(self.client.clone(), &self.namespace)
        }
    }

    impl Store for KubeStore {
        async fn load(&self) -> Result<Vec<Chunk>, String> {
            let lp = ListParams::default().labels(&format!("veyron.io/type={TYPE_LABEL_VALUE}"));
            let list = self
                .api()
                .list(&lp)
                .await
                .map_err(|e| format!("could not list the timeline ConfigMaps: {e}"))?;
            let mut chunks: Vec<Chunk> = list
                .items
                .iter()
                .filter_map(|cm| {
                    let raw = cm.data.as_ref()?.get(KEY)?;
                    match serde_json::from_str::<Chunk>(raw) {
                        Ok(c) => Some(c),
                        Err(e) => {
                            log::warn!(
                                "timeline: skipping unreadable chunk {}: {e}",
                                cm.metadata.name.as_deref().unwrap_or("?")
                            );
                            None
                        }
                    }
                })
                .collect();
            chunks.sort_by_key(|c| c.seq);
            Ok(chunks)
        }

        async fn save(&self, chunk: &Chunk) -> Result<(), String> {
            let json = serde_json::to_string(chunk).map_err(|e| e.to_string())?;
            let name = chunk_name(chunk.seq);
            let mut labels = BTreeMap::new();
            labels.insert("veyron.io/type".to_string(), TYPE_LABEL_VALUE.to_string());
            let mut data = BTreeMap::new();
            data.insert(KEY.to_string(), json);
            let cm = ConfigMap {
                metadata: kube::api::ObjectMeta {
                    name: Some(name.clone()),
                    labels: Some(labels),
                    ..Default::default()
                },
                data: Some(data),
                ..Default::default()
            };
            let api = self.api();
            let res = if api
                .get_opt(&name)
                .await
                .map_err(|e| e.to_string())?
                .is_some()
            {
                api.patch(&name, &PatchParams::default(), &Patch::Merge(cm))
                    .await
                    .map(|_| ())
            } else {
                api.create(&PostParams::default(), &cm).await.map(|_| ())
            };
            res.map_err(|e| format!("could not write {name}: {e}"))
        }

        async fn remove(&self, seq: u64) -> Result<(), String> {
            let name = chunk_name(seq);
            match self.api().delete(&name, &DeleteParams::default()).await {
                Ok(_) => Ok(()),
                Err(kube::Error::Api(e)) if e.code == 404 => Ok(()),
                Err(e) => Err(format!("could not delete {name}: {e}")),
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeStore {
        pub chunks: Mutex<Vec<Chunk>>,
        pub writes: Mutex<Vec<u64>>,
        /// Largest serialised chunk ever written (the 1 MiB ConfigMap limit is the point).
        pub max_written: Mutex<usize>,
    }

    impl Store for FakeStore {
        async fn load(&self) -> Result<Vec<Chunk>, String> {
            let mut v = self.chunks.lock().unwrap().clone();
            v.sort_by_key(|c| c.seq);
            Ok(v)
        }
        async fn save(&self, chunk: &Chunk) -> Result<(), String> {
            let n = chunk.bytes();
            let mut max = self.max_written.lock().unwrap();
            *max = (*max).max(n);
            self.writes.lock().unwrap().push(chunk.seq);
            let mut v = self.chunks.lock().unwrap();
            v.retain(|c| c.seq != chunk.seq);
            v.push(chunk.clone());
            Ok(())
        }
        async fn remove(&self, seq: u64) -> Result<(), String> {
            self.chunks.lock().unwrap().retain(|c| c.seq != seq);
            Ok(())
        }
    }
}
