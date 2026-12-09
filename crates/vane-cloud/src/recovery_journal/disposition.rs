//! Immutable decisions and checked observations for retained encrypted copies.
//! Adapters verify ciphertext/AAD and exact prefixes; no prefix is a credential.
use super::{
    DirectoryIdentity, Error, FileIdentity, Input, Result, Review, ReviewSnapshot, number,
};
use crate::recovery_authorization::{Authorization, AuthorizationSnapshot, valid_digest};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_ARCHIVE_ATTEMPTS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    SupersedeByReauthorization,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationSnapshot {
    pub version: u32,
    pub id: Uuid,
    pub action: Action,
    pub review_hash: String,
    pub review: ReviewSnapshot,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preparation {
    snapshot: PreparationSnapshot,
}
impl Preparation {
    pub fn new(id: Uuid, review: &Review, confirmed_hash: &str, action: Action) -> Result<Self> {
        if confirmed_hash != review.hash()? {
            return Err(Error::Changed);
        }
        Self::restore(PreparationSnapshot {
            version: 1,
            id,
            action,
            review_hash: confirmed_hash.into(),
            review: review.snapshot().clone(),
        })
    }
    pub fn restore(s: PreparationSnapshot) -> Result<Self> {
        let review = Review::restore(s.review.clone())?;
        if s.version != 1 || s.id.is_nil() || s.review_hash != review.hash()? {
            return Err(Error::Invalid);
        }
        let mut objects = std::collections::BTreeSet::new();
        for source in &s.review.observation.sources {
            if source.object.owner != s.review.observation.directory.owner
                || !objects.insert((&source.object.device, &source.object.inode))
            {
                return Err(Error::Invalid);
            }
        }
        Ok(Self { snapshot: s })
    }
    pub fn snapshot(&self) -> &PreparationSnapshot {
        &self.snapshot
    }
    pub fn hash(&self) -> Result<String> {
        hash(&self.snapshot)
    }
}

/// An absent path has neither an object nor a digest. Existing zero-length and
/// prefix copies retain their own current object and digest, without decoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyObservation {
    pub index: u32,
    pub object: Option<FileIdentity>,
    pub ciphertext_digest: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyState {
    Absent,
    Prefix,
    Complete,
}
impl CopyObservation {
    fn checked(&self, prep: &Preparation, directory: &DirectoryIdentity) -> Result<CopyState> {
        let source = prep
            .snapshot
            .review
            .observation
            .sources
            .get(self.index as usize)
            .ok_or(Error::Invalid)?;
        match (&self.object, &self.ciphertext_digest) {
            (None, None) => Ok(CopyState::Absent),
            (Some(object), Some(digest)) => {
                object.validate_size(true)?;
                let size = number(&object.size)?;
                let expected = number(&source.object.size)?;
                if object.owner != directory.owner || size > expected || !valid_digest(digest) {
                    return Err(Error::Invalid);
                }
                if size == expected {
                    if digest != &source.ciphertext_digest {
                        return Err(Error::Invalid);
                    }
                    Ok(CopyState::Complete)
                } else {
                    if size == 0 && digest != blake3::hash(&[]).to_hex().as_str() {
                        return Err(Error::Invalid);
                    }
                    Ok(CopyState::Prefix)
                }
            }
            _ => Err(Error::Invalid),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptObservation {
    pub attempt_id: Uuid,
    pub attempt_hash: String,
    pub copies: Vec<CopyObservation>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub directory: DirectoryIdentity,
    pub sources: Vec<CopyObservation>,
    pub attempts: Vec<AttemptObservation>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyReviewSnapshot {
    pub version: u32,
    pub preparation_id: Uuid,
    pub preparation_hash: String,
    pub epoch: Uuid,
    pub account_id: Uuid,
    #[serde(rename = "authorization_evidence")]
    pub authorization: AuthorizationSnapshot,
    pub binding_digest: String,
    pub layout: Layout,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyReview {
    snapshot: CopyReviewSnapshot,
}
impl CopyReview {
    pub fn new(
        input: &Input,
        prep: &Preparation,
        attempts: &[Attempt],
        layout: Layout,
    ) -> Result<Self> {
        let proof = input.authorization().snapshot();
        Self::restore(
            CopyReviewSnapshot {
                version: 1,
                preparation_id: prep.snapshot.id,
                preparation_hash: prep.hash()?,
                epoch: proof.epoch,
                account_id: proof.account_id,
                authorization: proof.clone(),
                binding_digest: input.binding_digest().into(),
                layout,
            },
            prep,
            attempts,
        )
    }
    pub fn restore(
        s: CopyReviewSnapshot,
        prep: &Preparation,
        attempts: &[Attempt],
    ) -> Result<Self> {
        let proof = Authorization::restore(s.authorization.clone()).map_err(|_| Error::Invalid)?;
        if s.version != 1
            || s.preparation_id != prep.snapshot.id
            || s.preparation_hash != prep.hash()?
            || s.epoch != proof.snapshot().epoch
            || s.account_id != proof.snapshot().account_id
            || s.account_id != prep.snapshot.review.account_id
            || s.authorization.user_id != prep.snapshot.review.authorization.user_id
            || !valid_digest(&s.binding_digest)
            || attempts.len() > MAX_ARCHIVE_ATTEMPTS
            || s.layout.attempts.len() != attempts.len()
        {
            return Err(Error::Invalid);
        }
        s.layout.directory.validate()?;
        let mut objects = std::collections::BTreeSet::new();
        let mut coverage =
            validate_copies(&s.layout.sources, prep, &s.layout.directory, &mut objects)?;
        if coverage.contains(&CopyState::Prefix) {
            return Err(Error::Invalid);
        }
        let mut ids = std::collections::BTreeSet::new();
        for (ordinal, (observed, attempt)) in s.layout.attempts.iter().zip(attempts).enumerate() {
            let a = attempt.snapshot();
            if a.preparation_id != s.preparation_id
                || a.preparation_hash != s.preparation_hash
                || a.ordinal as usize != ordinal
                || observed.attempt_id != a.id
                || observed.attempt_hash != attempt.hash()?
                || !ids.insert(a.id)
            {
                return Err(Error::Invalid);
            }
            for (i, state) in
                validate_copies(&observed.copies, prep, &s.layout.directory, &mut objects)?
                    .into_iter()
                    .enumerate()
            {
                if state == CopyState::Complete {
                    coverage[i] = state;
                }
            }
        }
        if coverage.iter().any(|s| *s != CopyState::Complete) {
            // Prefixes, opaque data or absent files cannot establish a basis.
            return Err(Error::Invalid);
        }
        Ok(Self { snapshot: s })
    }
    pub fn snapshot(&self) -> &CopyReviewSnapshot {
        &self.snapshot
    }
    pub fn hash(&self) -> Result<String> {
        hash(&self.snapshot)
    }
}
fn validate_copies(
    copies: &[CopyObservation],
    prep: &Preparation,
    directory: &DirectoryIdentity,
    objects: &mut std::collections::BTreeSet<(String, String)>,
) -> Result<Vec<CopyState>> {
    if copies.len() != prep.snapshot.review.observation.sources.len() {
        return Err(Error::Invalid);
    }
    copies
        .iter()
        .enumerate()
        .map(|(i, copy)| {
            if copy.index as usize != i {
                return Err(Error::Invalid);
            }
            if let Some(object) = &copy.object
                && !objects.insert((object.device.clone(), object.inode.clone()))
            {
                return Err(Error::Invalid);
            }
            copy.checked(prep, directory)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptSnapshot {
    pub version: u32,
    pub id: Uuid,
    pub ordinal: u32,
    pub preparation_id: Uuid,
    pub preparation_hash: String,
    pub review_hash: String,
    pub review: CopyReviewSnapshot,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    snapshot: AttemptSnapshot,
}
impl Attempt {
    pub fn new(
        id: Uuid,
        review: &CopyReview,
        prep: &Preparation,
        prior: &[Attempt],
    ) -> Result<Self> {
        Self::restore(
            AttemptSnapshot {
                version: 1,
                id,
                ordinal: u32::try_from(prior.len()).map_err(|_| Error::Invalid)?,
                preparation_id: prep.snapshot.id,
                preparation_hash: prep.hash()?,
                review_hash: review.hash()?,
                review: review.snapshot.clone(),
            },
            prep,
            prior,
        )
    }
    pub fn restore(s: AttemptSnapshot, prep: &Preparation, prior: &[Attempt]) -> Result<Self> {
        let review = CopyReview::restore(s.review.clone(), prep, prior)?;
        if s.version != 1
            || s.id.is_nil()
            || s.id == prep.snapshot.id
            || s.ordinal as usize != prior.len()
            || prior.len() >= MAX_ARCHIVE_ATTEMPTS
            || prior.iter().any(|a| a.snapshot.id == s.id)
            || s.preparation_id != prep.snapshot.id
            || s.preparation_hash != prep.hash()?
            || s.review_hash != review.hash()?
            || complete_attempt(&review.snapshot.layout, prep).is_some()
        {
            return Err(Error::Invalid);
        }
        Ok(Self { snapshot: s })
    }
    pub fn snapshot(&self) -> &AttemptSnapshot {
        &self.snapshot
    }
    pub fn hash(&self) -> Result<String> {
        hash(&self.snapshot)
    }
    pub fn target_name(&self, index: u32) -> Result<String> {
        if index as usize >= self.snapshot.review.layout.sources.len() {
            return Err(Error::Invalid);
        }
        Ok(format!(
            "{}.{}.{}.{index:02}.archive",
            self.snapshot.review.account_id, self.snapshot.preparation_id, self.snapshot.id
        ))
    }
}
fn complete_attempt(layout: &Layout, prep: &Preparation) -> Option<Uuid> {
    layout
        .attempts
        .iter()
        .find(|a| {
            a.copies.iter().enumerate().all(|(i, copy)| {
                let source = &prep.snapshot.review.observation.sources[i];
                copy.object
                    .as_ref()
                    .is_some_and(|o| o.size == source.object.size)
                    && copy.ciphertext_digest.as_deref() == Some(source.ciphertext_digest.as_str())
            })
        })
        .map(|a| a.attempt_id)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionSnapshot {
    pub version: u32,
    pub id: Uuid,
    pub preparation_id: Uuid,
    pub preparation_hash: String,
    pub final_attempt_id: Uuid,
    pub review_hash: String,
    pub review: CopyReviewSnapshot,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    snapshot: CompletionSnapshot,
}
impl Completion {
    /// Caller must have synchronized complete copies and their directory before
    /// committing this terminal decision. It never authorizes replay/removal.
    pub fn new(
        id: Uuid,
        review: &CopyReview,
        prep: &Preparation,
        attempts: &[Attempt],
    ) -> Result<Self> {
        let final_attempt_id =
            complete_attempt(&review.snapshot.layout, prep).ok_or(Error::Invalid)?;
        Self::restore(
            CompletionSnapshot {
                version: 1,
                id,
                preparation_id: prep.snapshot.id,
                preparation_hash: prep.hash()?,
                final_attempt_id,
                review_hash: review.hash()?,
                review: review.snapshot.clone(),
            },
            prep,
            attempts,
        )
    }
    pub fn restore(
        s: CompletionSnapshot,
        prep: &Preparation,
        attempts: &[Attempt],
    ) -> Result<Self> {
        let review = CopyReview::restore(s.review.clone(), prep, attempts)?;
        if s.version != 1
            || s.id.is_nil()
            || s.id == prep.snapshot.id
            || attempts.iter().any(|a| a.snapshot.id == s.id)
            || s.preparation_id != prep.snapshot.id
            || s.preparation_hash != prep.hash()?
            || s.review_hash != review.hash()?
            || !review.snapshot.layout.attempts.iter().any(|a| {
                a.attempt_id == s.final_attempt_id
                    && a.copies.iter().enumerate().all(|(i, c)| {
                        let original = &prep.snapshot.review.observation.sources[i];
                        c.object
                            .as_ref()
                            .is_some_and(|o| o.size == original.object.size)
                            && c.ciphertext_digest.as_deref()
                                == Some(original.ciphertext_digest.as_str())
                    })
            })
        {
            return Err(Error::Invalid);
        }
        Ok(Self { snapshot: s })
    }
    pub fn snapshot(&self) -> &CompletionSnapshot {
        &self.snapshot
    }
    pub fn hash(&self) -> Result<String> {
        hash(&self.snapshot)
    }
}
fn hash(value: &impl Serialize) -> Result<String> {
    Ok(
        blake3::hash(&serde_json::to_vec(value).map_err(|_| Error::Invalid)?)
            .to_hex()
            .to_string(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolSnapshot {
    pub preparation: PreparationSnapshot,
    pub attempts: Vec<AttemptSnapshot>,
    pub completion: Option<CompletionSnapshot>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Protocol {
    preparation: Preparation,
    attempts: Vec<Attempt>,
    completion: Option<Completion>,
}
impl Protocol {
    pub fn restore(s: ProtocolSnapshot) -> Result<Self> {
        if s.attempts.len() > MAX_ARCHIVE_ATTEMPTS {
            return Err(Error::Invalid);
        }
        let preparation = Preparation::restore(s.preparation)?;
        let mut attempts = Vec::new();
        for snapshot in s.attempts {
            attempts.push(Attempt::restore(snapshot, &preparation, &attempts)?);
        }
        let completion = s
            .completion
            .map(|s| Completion::restore(s, &preparation, &attempts))
            .transpose()?;
        Ok(Self {
            preparation,
            attempts,
            completion,
        })
    }
    pub fn preparation(&self) -> &Preparation {
        &self.preparation
    }
    pub fn attempts(&self) -> &[Attempt] {
        &self.attempts
    }
    pub fn completion(&self) -> Option<&Completion> {
        self.completion.as_ref()
    }
    pub fn snapshot(&self) -> ProtocolSnapshot {
        ProtocolSnapshot {
            preparation: self.preparation.snapshot().clone(),
            attempts: self.attempts.iter().map(|a| a.snapshot().clone()).collect(),
            completion: self.completion.as_ref().map(|c| c.snapshot().clone()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
