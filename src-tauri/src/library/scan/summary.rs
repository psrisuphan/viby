//! Scan summary accumulation and terminal payload shaping.

use crate::error::AppError;
use crate::models::{ScanIssue, ScanPayload, ScanRootOutcome, ScanRootStatus, ScanStatus};

pub(crate) const MAX_SCAN_ERROR_DETAILS: usize = 100;

#[derive(Clone, Debug, Default)]
pub(crate) struct ScanSummary {
    pub(crate) total_files: usize,
    pub(crate) processed_files: usize,
    pub(crate) current_file: String,
    pub(crate) new_tracks: usize,
    pub(crate) changed_tracks: usize,
    pub(crate) removed_tracks: usize,
    pub(crate) root_outcomes: Vec<ScanRootOutcome>,
    pub(crate) folder_errors: Vec<ScanIssue>,
    pub(crate) file_errors: Vec<ScanIssue>,
    pub(crate) message: Option<String>,
}

impl ScanSummary {
    pub(crate) fn payload(
        &self,
        status: ScanStatus,
        error: Option<&str>,
        include_failure_details: bool,
    ) -> ScanPayload {
        let partial_success = status == ScanStatus::Complete
            && (!self.folder_errors.is_empty() || !self.file_errors.is_empty());
        let folder_errors = if include_failure_details {
            self.folder_errors
                .iter()
                .take(MAX_SCAN_ERROR_DETAILS)
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let file_errors = if include_failure_details {
            self.file_errors
                .iter()
                .take(MAX_SCAN_ERROR_DETAILS)
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let root_outcomes = self
            .root_outcomes
            .iter()
            .take(MAX_SCAN_ERROR_DETAILS)
            .map(|root| {
                let mut root = root.clone();
                if !include_failure_details {
                    root.error = None;
                }
                root
            })
            .collect::<Vec<_>>();
        ScanPayload {
            total_files: self.total_files,
            processed_files: self.processed_files,
            current_file: self.current_file.clone(),
            status,
            new_tracks: self.new_tracks,
            changed_tracks: self.changed_tracks,
            removed_tracks: self.removed_tracks,
            skipped_files: self.file_errors.len(),
            failed_folders: self.folder_errors.len(),
            partial_success,
            error: error.map(str::to_string),
            error_details_truncated: include_failure_details
                && (self.folder_errors.len() > MAX_SCAN_ERROR_DETAILS
                    || self.file_errors.len() > MAX_SCAN_ERROR_DETAILS),
            root_outcomes_truncated: self.root_outcomes.len() > MAX_SCAN_ERROR_DETAILS,
            root_outcomes,
            folder_errors,
            file_errors,
            message: self.message.clone(),
            total_tracks: self.message.as_ref().map(|_| 0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanEvent {
    Progress,
    Complete,
}

pub(crate) fn finish_scan<F>(
    summary: &ScanSummary,
    outcome: Result<(), AppError>,
    mut emit: F,
) -> Result<ScanPayload, AppError>
where
    F: FnMut(ScanEvent, &ScanPayload),
{
    match outcome {
        Ok(()) => {
            let payload = summary.payload(ScanStatus::Complete, None, true);
            emit(ScanEvent::Progress, &payload);
            emit(ScanEvent::Complete, &payload);
            Ok(payload)
        }
        Err(error) => {
            let message = error.to_string();
            let mut failed_summary = summary.clone();
            for root in &mut failed_summary.root_outcomes {
                if matches!(
                    root.status,
                    ScanRootStatus::Complete | ScanRootStatus::Partial
                ) {
                    root.status = ScanRootStatus::Aborted;
                    root.pruning_skipped = true;
                    root.error = Some(message.clone());
                }
            }
            let payload = failed_summary.payload(ScanStatus::Error, Some(&message), true);
            emit(ScanEvent::Progress, &payload);
            emit(ScanEvent::Complete, &payload);
            Err(error)
        }
    }
}
