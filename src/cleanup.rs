//! Background worker draining durable DNS cleanup jobs enqueued inside
//! server and allocation deletion transactions.
use crate::{
    db::{CleanupJob, Domain},
    providers::{DnsProvider, StoredRecord},
};
use chrono::{Duration, Utc};
use shared::State;
use std::collections::HashMap;
use uuid::Uuid;

/// Maximum delivery attempts before an unrecoverable cleanup job is dropped.
const MAX_ATTEMPTS: i32 = 20;

/// Maximum jobs fetched per drain pass.
const BATCH_SIZE: i64 = 50;

/// Exponential backoff schedule: `1m -> 5m -> 15m -> 1h -> 6h`.
pub(crate) fn backoff_duration(attempts: i32) -> Duration {
    match attempts {
        ..=1 => Duration::minutes(1),
        2 => Duration::minutes(5),
        3 => Duration::minutes(15),
        4 => Duration::hours(1),
        _ => Duration::hours(6),
    }
}

/// Result of executing a single cleanup job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupJobOutcome {
    pub completed: bool,
    pub remaining: usize,
    pub error: Option<String>,
}

async fn run_job_with_provider(
    state: &State,
    job: CleanupJob,
    provider_result: &Result<Option<Box<dyn DnsProvider>>, String>,
    drop_on_max_attempts: bool,
) -> anyhow::Result<CleanupJobOutcome> {
    let mut remaining: Vec<StoredRecord> = Vec::new();
    let mut last_error: Option<String> = None;

    match provider_result {
        Ok(None) => {
            // Domain no longer exists; drop the job cleanly.
            CleanupJob::delete(&state.database, job.id).await?;
            return Ok(CleanupJobOutcome {
                completed: true,
                remaining: 0,
                error: None,
            });
        }
        Ok(Some(provider)) => {
            for record in job.records.iter() {
                if let Err(err) = provider.delete_record(&record.id).await {
                    last_error = Some(err.to_string());
                    remaining.push(record.clone());
                }
            }
        }
        Err(err) => {
            last_error = Some(err.clone());
            remaining = job.records.to_vec();
        }
    }

    if remaining.is_empty() {
        CleanupJob::delete(&state.database, job.id).await?;
        return Ok(CleanupJobOutcome {
            completed: true,
            remaining: 0,
            error: None,
        });
    }

    let next_attempts = job.attempts + 1;
    let error_text = last_error.unwrap_or_else(|| "unknown dns cleanup error".to_string());

    if drop_on_max_attempts && next_attempts >= MAX_ATTEMPTS {
        tracing::error!(
            job_id = job.id,
            domain = %job.domain_uuid,
            remaining = remaining.len(),
            attempts = next_attempts,
            "dropping exhausted dns cleanup job after max attempts: {error_text}"
        );
        CleanupJob::delete(&state.database, job.id).await?;
    } else {
        let next_attempt = Utc::now() + backoff_duration(next_attempts);
        tracing::warn!(
            job_id = job.id,
            domain = %job.domain_uuid,
            remaining = remaining.len(),
            attempts = next_attempts,
            next_attempt = %next_attempt,
            "rescheduling dns cleanup job after failure: {error_text}"
        );
        CleanupJob::reschedule(
            &state.database,
            job.id,
            &remaining,
            next_attempts,
            &error_text,
            next_attempt,
        )
        .await?;
    }

    Ok(CleanupJobOutcome {
        completed: false,
        remaining: remaining.len(),
        error: Some(error_text),
    })
}

/// Immediately executes one cleanup job (used by the admin "Retry now" action).
pub async fn retry_job(state: &State, job: CleanupJob) -> anyhow::Result<CleanupJobOutcome> {
    let provider_result = match Domain::by_uuid_write(&state.database, job.domain_uuid).await {
        Ok(Some(domain)) => match domain.provider_client(&state.database).await {
            Ok(provider) => Ok(Some(provider)),
            Err(err) => Err(err.to_string()),
        },
        Ok(None) => Ok(None),
        Err(err) => Err(err.to_string()),
    };

    run_job_with_provider(state, job, &provider_result, false).await
}

/// Drains one batch of due cleanup jobs, returning how many jobs were
/// processed.
pub async fn drain_once(state: &State) -> anyhow::Result<usize> {
    let jobs = CleanupJob::due(&state.database, BATCH_SIZE).await?;
    if jobs.is_empty() {
        return Ok(0);
    }

    let count = jobs.len();
    let mut providers: HashMap<Uuid, Result<Option<Box<dyn DnsProvider>>, String>> = HashMap::new();

    for job in jobs {
        let provider_result = match providers.entry(job.domain_uuid) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let loaded = match Domain::by_uuid_write(&state.database, job.domain_uuid).await {
                    Ok(Some(domain)) => match domain.provider_client(&state.database).await {
                        Ok(provider) => Ok(Some(provider)),
                        Err(err) => Err(err.to_string()),
                    },
                    Ok(None) => Ok(None),
                    Err(err) => Err(err.to_string()),
                };
                entry.insert(loaded)
            }
        };

        run_job_with_provider(state, job, provider_result, true).await?;
    }

    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_schedule_matches_expected_curve() {
        assert_eq!(backoff_duration(1), Duration::minutes(1));
        assert_eq!(backoff_duration(2), Duration::minutes(5));
        assert_eq!(backoff_duration(3), Duration::minutes(15));
        assert_eq!(backoff_duration(4), Duration::hours(1));
        assert_eq!(backoff_duration(5), Duration::hours(6));
        assert_eq!(backoff_duration(19), Duration::hours(6));
    }
}
