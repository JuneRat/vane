//! Checked immutable references, independent of database and filesystem types.
use super::{Error, Result, disposition::Protocol};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
use vane_core::ids::AccountId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    Source {
        protocol: usize,
        index: u32,
    },
    Archive {
        protocol: usize,
        attempt: usize,
        index: u32,
    },
}
impl Reference {
    pub fn protocol(&self) -> usize {
        match self {
            Self::Source { protocol, .. } | Self::Archive { protocol, .. } => *protocol,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalogue {
    protocols: Vec<Protocol>,
    names: BTreeMap<String, Reference>,
}
impl Catalogue {
    pub fn new(mut protocols: Vec<Protocol>) -> Result<Self> {
        if protocols.len() > 4096 {
            return Err(Error::Invalid);
        }
        protocols.sort_by_key(|p| p.preparation().snapshot().id);
        let mut names = BTreeMap::new();
        let mut ids = BTreeSet::new();
        let mut open = BTreeSet::new();
        let mut bytes = 0usize;
        for (i, p) in protocols.iter().enumerate() {
            let restored = Protocol::restore(p.snapshot())?;
            if restored != *p {
                return Err(Error::Invalid);
            }
            bytes = bytes
                .checked_add(
                    serde_json::to_vec(&p.snapshot())
                        .map_err(|_| Error::Invalid)?
                        .len(),
                )
                .ok_or(Error::Invalid)?;
            if bytes > 64 * 1024 * 1024 {
                return Err(Error::Invalid);
            }
            let s = p.preparation().snapshot();
            if !ids.insert(s.id) || (p.completion().is_none() && !open.insert(s.review.account_id))
            {
                return Err(Error::Invalid);
            }
            for (index, source) in s.review.observation.sources.iter().enumerate() {
                if names
                    .insert(
                        source.name.clone(),
                        Reference::Source {
                            protocol: i,
                            index: index as u32,
                        },
                    )
                    .is_some()
                {
                    return Err(Error::Invalid);
                }
            }
            for (j, a) in p.attempts().iter().enumerate() {
                if !ids.insert(a.snapshot().id) {
                    return Err(Error::Invalid);
                }
                for index in 0..s.review.observation.sources.len() {
                    if names
                        .insert(
                            a.target_name(index as u32)?,
                            Reference::Archive {
                                protocol: i,
                                attempt: j,
                                index: index as u32,
                            },
                        )
                        .is_some()
                    {
                        return Err(Error::Invalid);
                    }
                }
            }
            if let Some(c) = p.completion()
                && !ids.insert(c.snapshot().id)
            {
                return Err(Error::Invalid);
            }
        }
        Ok(Self { protocols, names })
    }
    pub fn is_empty(&self) -> bool {
        self.protocols.is_empty()
    }
    pub fn protocols(&self) -> &[Protocol] {
        &self.protocols
    }
    pub fn reference(&self, name: &str) -> Option<&Reference> {
        self.names.get(name)
    }
    pub fn account(&self, reference: &Reference) -> Option<AccountId> {
        self.protocols
            .get(reference.protocol())
            .map(|p| AccountId::from_uuid(p.preparation().snapshot().review.account_id))
    }
    pub fn preparation(&self, id: Uuid) -> Option<&Protocol> {
        self.protocols
            .iter()
            .find(|p| p.preparation().snapshot().id == id)
    }
    /// Late publication cannot remove another account's receipts or change an
    /// old preparation, attempt, or terminal completion.
    pub fn extends(&self, old: &Self) -> bool {
        old.protocols.iter().all(|p| {
            self.preparation(p.preparation().snapshot().id)
                .is_some_and(|new| {
                    new.preparation() == p.preparation()
                        && new.attempts().starts_with(p.attempts())
                        && p.completion().is_none_or(|c| new.completion() == Some(c))
                })
        })
    }
}
