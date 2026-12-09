//! Recovery decisions own orchestration; ports commit before file effects.
use super::disposition::{Action, Attempt, Completion, CopyReview, Layout, Preparation, Protocol};
use super::*;

#[async_trait::async_trait]
pub trait DispositionPort: ReviewPort {
    async fn catalogue(&self) -> Result<Catalogue>;
    async fn layout(&self, preparation: &Preparation) -> Result<Layout>;
    async fn prepare(&self, preparation: &Preparation) -> Result<Preparation>;
    async fn attempt(&self, attempt: &Attempt) -> Result<Attempt>;
    /// Reserve capacity, recheck input and probe, then dispatch under the lease.
    async fn copy(&self, input: &Input, attempt: &Attempt) -> Result<()>;
    async fn synchronize(&self, input: &Input, preparation: &Preparation) -> Result<()>;
    async fn complete(&self, completion: &Completion) -> Result<Completion>;
    /// Publish the committed catalogue, decode this protocol's exact old record,
    /// and compare-settle only that record. No original path is removed.
    async fn settle(&self, protocol: &Protocol) -> Result<()>;
    /// Short current-input fence; it preserves the historical completion row.
    async fn settlement_fence(&self, review: &SettlementReview) -> Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettlementReviewSnapshot {
    pub version: u32,
    pub epoch: Uuid,
    pub account_id: Uuid,
    pub preparation_id: Uuid,
    pub preparation_hash: String,
    pub completion_id: Uuid,
    pub completion_hash: String,
    #[serde(rename = "authorization_evidence")]
    pub authorization: AuthorizationSnapshot,
    pub binding_digest: String,
    pub layout: Layout,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementReview {
    snapshot: SettlementReviewSnapshot,
}
impl SettlementReview {
    pub fn new(input: &Input, protocol: &Protocol, layout: Layout) -> Result<Self> {
        // Reuse checked current proof, source coverage and complete retained set.
        CopyReview::new(
            input,
            protocol.preparation(),
            protocol.attempts(),
            layout.clone(),
        )?;
        let completion = protocol.completion().ok_or(Error::Changed)?;
        if layout
            .attempts
            .iter()
            .zip(&completion.snapshot().review.layout.attempts)
            .any(|(current, accepted)| {
                current.copies.iter().zip(&accepted.copies).any(|(c, a)| {
                    c.object.as_ref().map(|o| &o.size) != a.object.as_ref().map(|o| &o.size)
                        || c.ciphertext_digest != a.ciphertext_digest
                })
            })
        {
            return Err(Error::Changed);
        }
        Ok(Self {
            snapshot: SettlementReviewSnapshot {
                version: 1,
                epoch: input.authorization().snapshot().epoch,
                account_id: input.account().id().as_uuid(),
                preparation_id: protocol.preparation().snapshot().id,
                preparation_hash: protocol.preparation().hash()?,
                completion_id: completion.snapshot().id,
                completion_hash: completion.hash()?,
                authorization: input.authorization().snapshot().clone(),
                binding_digest: input.binding_digest().into(),
                layout,
            },
        })
    }
    pub fn snapshot(&self) -> &SettlementReviewSnapshot {
        &self.snapshot
    }
    pub fn hash(&self) -> Result<String> {
        Ok(
            blake3::hash(&serde_json::to_vec(&self.snapshot).map_err(|_| Error::Invalid)?)
                .to_hex()
                .to_string(),
        )
    }
}

pub struct DispositionService<'a, P>(&'a P);
impl<'a, P: DispositionPort> DispositionService<'a, P> {
    pub fn new(port: &'a P) -> Self {
        Self(port)
    }
    pub async fn prepare(
        &self,
        account: AccountId,
        epoch: Uuid,
        hash: &str,
        action: Action,
    ) -> Result<Preparation> {
        let review = ReviewService::new(self.0).review(account).await?;
        confirm(epoch, hash, review.snapshot().epoch, &review.hash()?)?;
        let prep = Preparation::new(Uuid::now_v7(), &review, hash, action)?;
        let saved = self.0.prepare(&prep).await?;
        if saved != prep {
            return Err(Error::Changed);
        }
        Ok(saved)
    }
    async fn unfinished(&self, account: AccountId) -> Result<Protocol> {
        self.0
            .catalogue()
            .await?
            .protocols()
            .iter()
            .find(|p| {
                p.preparation().snapshot().review.account_id == account.as_uuid()
                    && p.completion().is_none()
            })
            .cloned()
            .ok_or(Error::Missing)
    }
    async fn checked_copy(
        &self,
        account: AccountId,
        protocol: &Protocol,
    ) -> Result<(Input, CopyReview)> {
        let before = self.0.input(account).await?;
        if before.account().id() != account {
            return Err(Error::Changed);
        }
        let review = CopyReview::new(
            &before,
            protocol.preparation(),
            protocol.attempts(),
            self.0.layout(protocol.preparation()).await?,
        )?;
        self.0.probe(&before).await?;
        let after = self.0.input(account).await?;
        if !same_input(&before, &after)
            || self
                .0
                .catalogue()
                .await?
                .preparation(protocol.preparation().snapshot().id)
                != Some(protocol)
            || self.0.layout(protocol.preparation()).await? != review.snapshot().layout
        {
            return Err(Error::Changed);
        }
        Ok((after, review))
    }
    pub async fn copy_review(&self, account: AccountId) -> Result<CopyReview> {
        let protocol = self.unfinished(account).await?;
        Ok(self.checked_copy(account, &protocol).await?.1)
    }
    pub async fn copy(&self, account: AccountId, epoch: Uuid, hash: &str) -> Result<Attempt> {
        let protocol = self.unfinished(account).await?;
        let (input, review) = self.checked_copy(account, &protocol).await?;
        confirm(epoch, hash, review.snapshot().epoch, &review.hash()?)?;
        let attempt = Attempt::new(
            Uuid::now_v7(),
            &review,
            protocol.preparation(),
            protocol.attempts(),
        )?;
        let saved = self.0.attempt(&attempt).await?;
        if saved != attempt {
            return Err(Error::Changed);
        }
        self.0.copy(&input, &saved).await?;
        Ok(saved)
    }
    pub async fn complete(
        &self,
        account: AccountId,
        epoch: Uuid,
        hash: &str,
    ) -> Result<Completion> {
        let protocol = self.unfinished(account).await?;
        let (input, review) = self.checked_copy(account, &protocol).await?;
        confirm(epoch, hash, review.snapshot().epoch, &review.hash()?)?;
        // Reject an incomplete set before asking the adapter to synchronize it.
        let completion = Completion::new(
            Uuid::now_v7(),
            &review,
            protocol.preparation(),
            protocol.attempts(),
        )?;
        self.0.synchronize(&input, protocol.preparation()).await?;
        let (_, current) = self.checked_copy(account, &protocol).await?;
        if current != review {
            return Err(Error::Changed);
        }
        let saved = self.0.complete(&completion).await?;
        if saved != completion {
            return Err(Error::Changed);
        }
        let mut snapshot = protocol.snapshot();
        snapshot.completion = Some(saved.snapshot().clone());
        self.0.settle(&Protocol::restore(snapshot)?).await?;
        Ok(saved)
    }
    async fn checked_settlement(
        &self,
        account: AccountId,
        preparation: Uuid,
    ) -> Result<(Protocol, SettlementReview)> {
        let protocol = self
            .0
            .catalogue()
            .await?
            .preparation(preparation)
            .cloned()
            .ok_or(Error::Missing)?;
        if protocol.preparation().snapshot().review.account_id != account.as_uuid()
            || protocol.completion().is_none()
        {
            return Err(Error::Changed);
        }
        let (input, review) = self.checked_copy(account, &protocol).await?;
        Ok((
            protocol.clone(),
            SettlementReview::new(&input, &protocol, review.snapshot().layout.clone())?,
        ))
    }
    pub async fn settlement_review(
        &self,
        account: AccountId,
        preparation: Uuid,
    ) -> Result<SettlementReview> {
        Ok(self.checked_settlement(account, preparation).await?.1)
    }
    pub async fn settle(
        &self,
        account: AccountId,
        preparation: Uuid,
        epoch: Uuid,
        hash: &str,
    ) -> Result<Completion> {
        let (protocol, review) = self.checked_settlement(account, preparation).await?;
        confirm(epoch, hash, review.snapshot().epoch, &review.hash()?)?;
        self.0.settlement_fence(&review).await?;
        self.0.settle(&protocol).await?;
        protocol.completion().cloned().ok_or(Error::Changed)
    }
}
pub fn same_input(before: &Input, after: &Input) -> bool {
    before.account().id() == after.account().id()
        && before.authorization() == after.authorization()
        && before.binding_digest() == after.binding_digest()
}
fn confirm(epoch: Uuid, hash: &str, current_epoch: Uuid, current_hash: &str) -> Result<()> {
    if epoch.is_nil() || epoch != current_epoch || hash != current_hash {
        return Err(Error::Changed);
    }
    Ok(())
}
