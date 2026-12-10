use std::{collections::VecDeque, mem::size_of, time::Duration};

use roost_core::{
    unix_timestamp,
    worker_runtime::{OutputStream, OutputSummary, ProcessProfileId, ProcessStatus},
};
use roost_ipc::logs::{Entry, GapReason, Record, Scope, Source};
use roost_process::{DrainResult, Interruption};

const RECORD_CAP: usize = 4096;
const TEXT_CAP: usize = 2 * 1024 * 1024;
const PER_PIPE: usize = 2;
const STAGE_CAP: usize = crate::supervisor::MAX_ACTIVE * 2 * (PER_PIPE + 2);
const RECENT_ROWS: usize = 128;
const RECENT_BYTES: usize = 64 * 1024;

pub(crate) struct Staged {
    scope: Scope,
    profile_id: uuid::Uuid,
    slot: u32,
    entry: Entry,
}

impl Staged {
    fn text(&self) -> Option<&String> {
        match &self.entry {
            Entry::Output { summary } => Some(&summary.text),
            Entry::CaptureGap { .. } => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Stage {
    staged: Vec<Staged>,
}

impl Stage {
    pub(crate) fn pipe<P: ProcessProfileId>(
        &mut self,
        status: &ProcessStatus<P>,
        stream: OutputStream,
        drained: &DrainResult,
        ring: &VecDeque<OutputSummary>,
    ) {
        let kept = drained.summaries.min(PER_PIPE);
        let skipped = drained.summaries - kept;
        if skipped > 0 {
            self.gap(
                status,
                stream,
                GapReason::IngressLimit,
                Some(skipped as u32),
            );
        }
        let mut latest = ring
            .iter()
            .rev()
            .filter(|row| row.stream == stream)
            .take(kept);
        // Reverse the bounded suffix back into capture order.
        let newest = latest.next();
        let oldest = latest.next();
        for row in [oldest, newest].into_iter().flatten() {
            self.push(
                status,
                Entry::Output {
                    summary: row.clone(),
                },
            );
        }
        if let Some(reason) = drained.interrupted {
            let reason = match reason {
                Interruption::Read => GapReason::PipeReadInterrupted,
                Interruption::ExitWithOpenPipe => GapReason::ExitDrainInterrupted,
            };
            self.gap(status, stream, reason, None);
        }
    }

    pub(crate) fn gap<P: ProcessProfileId>(
        &mut self,
        status: &ProcessStatus<P>,
        stream: OutputStream,
        reason: GapReason,
        omitted: Option<u32>,
    ) {
        self.push(
            status,
            Entry::CaptureGap {
                instance_id: status.id,
                generation: status.generation,
                at: unix_timestamp(),
                stream,
                reason,
                omitted,
            },
        );
    }

    fn push<P: ProcessProfileId>(&mut self, status: &ProcessStatus<P>, entry: Entry) {
        // Every guardian uses one of MAX_ACTIVE reservations. Each pipe makes
        // at most two rows, one ingress marker and one interruption marker.
        assert!(
            self.staged.len() < STAGE_CAP,
            "supervised log staging capacity exceeded"
        );
        if self.staged.is_empty() {
            self.staged.reserve_exact(STAGE_CAP);
        }
        self.staged.push(Staged {
            scope: Scope {
                project_id: status.project_id,
                source: if P::SCHEDULER {
                    Source::Scheduler
                } else {
                    Source::Workers
                },
            },
            profile_id: status.profile_id.uuid(),
            slot: status.slot,
            entry,
        });
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.staged.is_empty()
    }
}

pub(crate) struct Journal {
    pub lineage: String,
    pub high: u64,
    pub pruned: u64,
    entries: VecDeque<Staged>,
    text: usize,
    text_capacity: usize,
    admitted: u64,
    omitted: u64,
    interrupted: u64,
    batches: u64,
    publication_time: Duration,
}

impl Journal {
    pub fn new() -> Self {
        Self {
            lineage: uuid::Uuid::new_v4().to_string(),
            high: 0,
            pruned: 0,
            entries: VecDeque::new(),
            text: 0,
            text_capacity: 0,
            admitted: 0,
            omitted: 0,
            interrupted: 0,
            batches: 0,
            publication_time: Duration::ZERO,
        }
    }

    pub fn publish(&mut self, stage: &mut Stage) {
        if stage.is_empty() {
            return;
        }
        let started = std::time::Instant::now();
        if self.entries.capacity() == 0 {
            self.entries.reserve_exact(RECORD_CAP);
        }
        self.batches += 1;
        for item in stage.staged.drain(..) {
            let text = item.text().map_or(0, String::len);
            while self.entries.len() == RECORD_CAP || self.text + text > TEXT_CAP {
                let evicted = self
                    .entries
                    .pop_front()
                    .expect("one summary fits the journal");
                self.text -= evicted.text().map_or(0, String::len);
                self.text_capacity -= evicted.text().map_or(0, String::capacity);
                self.pruned += 1;
            }
            self.text += text;
            self.text_capacity += item.text().map_or(0, String::capacity);
            self.high += 1;
            match &item.entry {
                Entry::Output { .. } => self.admitted += 1,
                Entry::CaptureGap {
                    omitted: Some(count),
                    ..
                } => self.omitted += u64::from(*count),
                Entry::CaptureGap { omitted: None, .. } => self.interrupted += 1,
            }
            self.entries.push_back(item);
        }
        self.publication_time += started.elapsed();
    }

    /// Select an immutable suffix while holding the same lock as its watermark.
    /// The byte charge includes UTF-8 text and the fixed in-memory entry.
    pub fn recent(&self, scope: Scope) -> (u64, Option<u64>) {
        let mut rows = 0;
        let mut bytes = 0;
        for (index, item) in self.entries.iter().enumerate().rev() {
            if item.scope != scope {
                continue;
            }
            let charged = size_of::<Staged>() + item.text().map_or(0, String::len);
            if rows == RECENT_ROWS || bytes + charged > RECENT_BYTES {
                let skipped = self.pruned + index as u64 + 1;
                return (skipped, Some(skipped));
            }
            rows += 1;
            bytes += charged;
        }
        (self.pruned, None)
    }

    pub fn scan(&self, scope: Scope, after: u64, through: u64, limit: usize) -> (Vec<Record>, u64) {
        if through <= after {
            return (Vec::new(), 0);
        }
        let start = (after - self.pruned) as usize;
        let end = (through - self.pruned) as usize;
        let mut scanned = 0;
        let rows = self
            .entries
            .range(start..end)
            .enumerate()
            .inspect(|_| scanned += 1)
            .filter(|(_, item)| item.scope == scope)
            .take(limit)
            .map(|(offset, item)| Record {
                sequence: (after + offset as u64 + 1).to_string(),
                project_id: scope.project_id,
                source: scope.source,
                profile_id: item.profile_id,
                slot: item.slot,
                entry: item.entry.clone(),
            })
            .collect();
        (rows, scanned)
    }

    pub fn has_retained(&self, scope: Scope) -> bool {
        self.entries.iter().any(|item| item.scope == scope)
    }

    pub fn trace(&self) {
        tracing::debug!(
            admitted = self.admitted,
            omitted = self.omitted,
            interruptions = self.interrupted,
            evicted = self.pruned,
            retained = self.entries.len(),
            retained_text = self.text,
            retained_allocated_bytes =
                self.entries.capacity() * size_of::<Staged>() + self.text_capacity,
            stage_entries = STAGE_CAP,
            stage_entry_bytes = size_of::<Staged>(),
            batches = self.batches,
            publication_us = self.publication_time.as_micros() as u64,
            "log journal stopped"
        );
    }
}
