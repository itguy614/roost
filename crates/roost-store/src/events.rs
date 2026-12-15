use roost_core::{ProjectId, event::Event};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Store, metrics::HistoryState};

const CAPACITY: &str = "2048";

pub struct EventQuery<'a> {
    pub project: Option<ProjectId>,
    pub lineage: Option<&'a str>,
    pub after: u64,
    pub high: Option<u64>,
    pub limit: u32,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct EventBoundary {
    pub sequence: String,
    pub at: u64,
}

pub enum EventPage {
    Rows {
        state: HistoryState,
        rows: Vec<Value>,
    },
    Expired {
        state: HistoryState,
        earliest: Option<EventBoundary>,
    },
    DifferentLineage,
}

#[derive(Debug)]
pub enum EventLookup {
    Found {
        event: Event,
        sequence: String,
        project_name: Option<String>,
        profile_name: Option<String>,
    },
    Unavailable,
    DifferentLineage,
}

impl Store {
    /// Looks up one retained event by its indexed UUID under a consistent
    /// event-lineage and metadata snapshot. It never scans event history.
    pub fn event_get(&self, id: uuid::Uuid, lineage: &str) -> Result<EventLookup, Error> {
        #[derive(Deserialize)]
        struct EventRow {
            event: Event,
            sequence: String,
            stored_project_id: String,
            project_name: Option<String>,
            profile_name: Option<String>,
        }

        self.transaction_with(c"BEGIN", |store| {
            let current_lineage = store
                .0
                .query(
                    c"SELECT lineage FROM daemon_event_state WHERE singleton=1",
                    &[],
                )?
                .into_iter()
                .next()
                .ok_or(Error::Schema)?;
            if current_lineage != lineage {
                return Ok(EventLookup::DifferentLineage);
            }

            let rows = store.0.query(
                c"SELECT json_object(
                    'event',json(e.data),
                    'sequence',CAST(e.sequence AS TEXT),
                    'stored_project_id',e.project_id,
                    'project_name',json_extract(p.data,'$.name'),
                    'profile_name',CASE WHEN json_extract(e.data,'$.process_kind')='worker'
                        THEN json_extract(w.data,'$.name') ELSE NULL END
                )
                FROM daemon_events AS e
                LEFT JOIN projects AS p ON p.id=e.project_id
                LEFT JOIN worker_profiles AS w
                    ON w.id=json_extract(e.data,'$.profile_id')
                    AND w.project_id=e.project_id
                    AND json_extract(e.data,'$.process_kind')='worker'
                WHERE e.id=?1",
                &[Some(&id.to_string())],
            )?;
            let Some(row) = rows.first() else {
                return Ok(EventLookup::Unavailable);
            };
            let row: EventRow = serde_json::from_str(row)?;
            if row.event.id != id || row.event.project_id.0.to_string() != row.stored_project_id {
                return Err(Error::Schema);
            }
            Ok(EventLookup::Found {
                event: row.event,
                sequence: row.sequence,
                project_name: row.project_name,
                profile_name: row.profile_name,
            })
        })
    }

    /// Called inside the transaction committing the event's source record.
    pub(crate) fn append_event(&self, event: &Event) -> Result<(), Error> {
        let data = serde_json::to_string(event)?;
        self.0.query(
            c"INSERT INTO daemon_events(id,project_id,kind,data)
            VALUES (?1,?2,json_extract(?3,'$.kind'),?3) ON CONFLICT(id) DO NOTHING",
            &[
                Some(&event.id.to_string()),
                Some(&event.project_id.0.to_string()),
                Some(&data),
            ],
        )?;
        self.0.query(
            c"UPDATE daemon_event_state SET pruned = max(pruned,coalesce(
            (SELECT sequence FROM daemon_events ORDER BY sequence DESC LIMIT 1 OFFSET ?1),0))",
            &[Some(CAPACITY)],
        )?;
        self.0.exec(
            c"DELETE FROM daemon_events WHERE sequence <= (SELECT pruned FROM daemon_event_state)",
        )?;
        Ok(())
    }

    pub fn record_recovery_failure(&self, event: &Event) -> Result<(), Error> {
        self.transaction(|store| store.append_event(event))?;
        self.wake_events();
        Ok(())
    }

    pub fn event_history(&self, query: EventQuery<'_>) -> Result<EventPage, Error> {
        #[derive(Deserialize)]
        struct State {
            lineage: String,
            pruned: u64,
            high: u64,
        }
        self.transaction_with(c"BEGIN", |store| {
            let state = store.0.query(c"SELECT json_object('lineage',lineage,'pruned',pruned,
                'high',max(pruned,coalesce((SELECT max(sequence) FROM daemon_events),0))) FROM daemon_event_state", &[])?;
            let State { lineage, pruned, high } = serde_json::from_str(state.first().ok_or(Error::Schema)?)?;
            if query.lineage.is_some_and(|value| value != lineage) {
                return Ok(EventPage::DifferentLineage);
            }
            let state = HistoryState { lineage, pruned, high };
            if query.lineage.is_some() && query.after < pruned {
                let first = store.0.query(c"SELECT json_object('sequence', CAST(sequence AS TEXT), 'at', json_extract(data,'$.at'))
                    FROM daemon_events ORDER BY sequence LIMIT 1", &[])?;
                let earliest = first.first().map(|row| serde_json::from_str(row)).transpose()?;
                return Ok(EventPage::Expired { state, earliest });
            }
            let rows = store.0.query(c"SELECT json_set(data,'$.sequence',CAST(sequence AS TEXT))
                FROM daemon_events WHERE (?1 IS NULL OR project_id=?1)
                AND sequence>?2 AND sequence<=?3 ORDER BY sequence LIMIT ?4",
                &[query.project.map(|id| id.0.to_string()).as_deref(), Some(&query.after.max(pruned).to_string()),
                Some(&query.high.unwrap_or(high).to_string()),Some(&query.limit.to_string())])?
                .iter().map(|row| serde_json::from_str(row).map_err(Error::from)).collect::<Result<_,_>>()?;
            Ok(EventPage::Rows {state,rows})
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPolicy {
    Eligible,
    OptedOut,
    Suppressed,
    Unsupported,
    EventUnavailable,
}

impl Store {
    pub fn notification_policy(
        &self,
        id: uuid::Uuid,
        lineage: &str,
    ) -> Result<NotificationPolicy, Error> {
        use NotificationPolicy::*;
        self.transaction_with(c"BEGIN", |store| {
            if store.0.query(
                c"SELECT 1 FROM daemon_event_state WHERE lineage=?1",
                &[Some(lineage)],
            )? != ["1"]
            {
                return Ok(EventUnavailable);
            }
            let event: Option<Event> = store.one(
                c"SELECT data FROM daemon_events WHERE id=?1",
                &id.to_string(),
            )?;
            let Some(event) = event else {
                return Ok(EventUnavailable);
            };
            if event.actions_suppressed {
                return Ok(Suppressed);
            }
            if event.process_kind != roost_core::metrics::ProcessKind::Worker {
                return Ok(Unsupported);
            }
            let profile =
                store.get_worker_profile(roost_core::WorkerProfileId(event.profile_id))?;
            Ok(
                if profile.is_some_and(|profile| {
                    profile.project_id == event.project_id
                        && profile.enabled
                        && profile.notifications
                }) {
                    Eligible
                } else {
                    OptedOut
                },
            )
        })
    }
}
