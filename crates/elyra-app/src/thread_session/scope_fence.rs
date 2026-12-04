//! Scope Fence after a turn: the files the turn changed outside its
//! instruction's approved plan, for the user to put back or allow before the
//! checks run (see `crate::scope_fence`).

use super::*;

impl ThreadSession {
    /// With Settings → Hold turns to the approved plan and a plan approved
    /// for this instruction: look for files changed outside it. True when
    /// that took over the rest of the turn.
    pub(super) fn hold_to_plan(&mut self, spent_before: f64, cx: &mut Context<Self>) -> bool {
        if self.skip_checks || !crate::preferences::Preferences::global(cx).hold_to_plan {
            return false;
        }
        let Some(fence) = crate::scope_fence::active(&self.items) else {
            return false;
        };
        let dir = self.working_dir();
        self.activity = Some("Comparing the changes with the plan".into());
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let root = elyra_git::repo_root(&dir)?;
            crate::scope_fence::check(&root, &fence)
        });
        cx.spawn(async move |this, cx| {
            let outside = job.await;
            let _ = this.update(cx, |this, cx| {
                this.activity = None;
                let outside = match outside {
                    Ok(outside) => outside,
                    Err(err) => {
                        log::warn!("scope fence: {err:#}");
                        Vec::new()
                    }
                };
                if outside.is_empty() || this.stopped {
                    this.after_turn(false, spent_before, cx);
                    return;
                }
                this.append(
                    ItemContent::ScopeFence {
                        outside,
                        decision: None,
                    },
                    cx,
                );
                this.fence_hold = Some(spent_before);
                this.set_status(ThreadStatus::NeedsApproval, cx);
                this.save_thread(cx);
                cx.emit(SessionEvent::NeedsAttention);
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// The answer on a Scope Fence card: put the files back (as they were
    /// before the instruction) or allow them; then the turn goes on to its
    /// checks.
    pub fn decide_fence(&mut self, card: ItemId, put_back: bool, cx: &mut Context<Self>) {
        let Some(index) = self.items.iter().position(|item| item.id == card) else {
            return;
        };
        let ItemContent::ScopeFence {
            outside,
            decision: None,
        } = &self.items[index].content
        else {
            return;
        };
        let outside = outside.clone();
        let decision = if put_back {
            elyra_core::FenceDecision::PutBack
        } else {
            elyra_core::FenceDecision::Allowed
        };
        // Where the instruction started: the card belongs to it.
        let base = crate::scope_fence::active(&self.items[..index]).map(|fence| fence.base);
        let dir = self.working_dir();
        let job = cx.background_executor().spawn(async move {
            if !put_back {
                return Ok(());
            }
            let base =
                base.ok_or_else(|| anyhow::anyhow!("the instruction's checkpoint is gone"))?;
            let root = elyra_git::repo_root(&dir)?;
            crate::scope_fence::put_back(&root, &base, &outside)?;
            anyhow::Ok(())
        });
        cx.spawn(async move |this, cx| {
            let done = job.await;
            let _ = this.update(cx, |this, cx| {
                let Some(index) = this.items.iter().position(|item| item.id == card) else {
                    return;
                };
                if let Err(err) = done {
                    this.notice(format!("Couldn't put the files back: {err:#}"), true, cx);
                    return;
                }
                let ItemContent::ScopeFence {
                    outside,
                    decision: slot,
                } = &mut this.items[index].content
                else {
                    return;
                };
                if slot.is_some() {
                    return;
                }
                *slot = Some(decision);
                if put_back {
                    let note = crate::scope_fence::note(outside);
                    this.rewrite_note = Some(match this.rewrite_note.take() {
                        Some(earlier) => format!("{earlier}\n\n{note}"),
                        None => note,
                    });
                }
                this.persist_item(index, cx);
                if let Some(spent_before) = this.fence_hold.take() {
                    this.set_status(ThreadStatus::Running, cx);
                    this.after_turn(false, spent_before, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
