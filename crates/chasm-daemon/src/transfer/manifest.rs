//! Manifest JSON encoding, SHA-256 digest calculation, and wire/worktree
//! type conversions for daemon transfers.

use chasm_protocol::{
    Rejection, TransferDirection, TransferErrorCode, TransferId, TransferManifest,
};
use chasm_worktree::transfer::{BundleManifest, TransferError};
use sha2::{Digest, Sha256};

use super::err_internal;

/// Serializes `manifest` using compact JSON and returns `(json, sha256_hex)`.
/// Exact byte layout is preserved for `transfers.manifest_digest` compatibility.
pub(super) fn encode_manifest(manifest: &TransferManifest) -> Result<(String, String), Rejection> {
    let json = serde_json::to_string(manifest).map_err(err_internal)?;
    let digest = sha256_hex(json.as_bytes());
    Ok((json, digest))
}

pub(super) fn to_wire_manifest(m: &BundleManifest) -> TransferManifest {
    TransferManifest {
        transfer_id: TransferId(m.transfer_id.clone()),
        ref_name: m.ref_name.clone(),
        tip_oid: m.tip_oid.clone(),
        source_head: m.source_head.clone(),
        tree_oid: m.tree_oid.clone(),
        is_wip: m.is_wip,
        object_format: m.object_format.clone(),
        prerequisites: m.prerequisites.clone(),
        is_seed: m.is_seed,
        bundle_bytes: m.bundle_bytes,
        bundle_sha256: m.bundle_sha256.clone(),
        origin: m.origin.clone(),
    }
}

pub(super) fn to_wt_manifest(m: &TransferManifest) -> BundleManifest {
    BundleManifest {
        transfer_id: m.transfer_id.0.clone(),
        ref_name: m.ref_name.clone(),
        tip_oid: m.tip_oid.clone(),
        source_head: m.source_head.clone(),
        tree_oid: m.tree_oid.clone(),
        is_wip: m.is_wip,
        object_format: m.object_format.clone(),
        prerequisites: m.prerequisites.clone(),
        is_seed: m.is_seed,
        bundle_bytes: m.bundle_bytes,
        bundle_sha256: m.bundle_sha256.clone(),
        origin: m.origin.clone(),
    }
}

pub(super) fn direction_to_sql(d: TransferDirection) -> &'static str {
    match d {
        TransferDirection::Incoming {} => "incoming",
        TransferDirection::Outgoing {} => "outgoing",
        TransferDirection::Seed {} => "seed",
        TransferDirection::Return {} => "return",
    }
}

pub(super) fn transfer_error_code(err: &TransferError) -> &'static str {
    match err {
        TransferError::NotGit => "NotGit",
        TransferError::UnbornHead => "UnbornHead",
        TransferError::Conflicted { .. } => "Conflicted",
        TransferError::UnsupportedSparseCheckout => "UnsupportedSparseCheckout",
        TransferError::NestedRepo { .. } => "NestedRepo",
        TransferError::UnsupportedSubmodule { .. } => "UnsupportedSubmodule",
        TransferError::MissingLfsContent { .. } => "MissingLfsContent",
        TransferError::HeadChanged { .. } | TransferError::WorktreeChanged => "PreviewChanged",
        TransferError::ObjectFormatMismatch { .. } => "ObjectFormatMismatch",
        TransferError::BundleTooLarge { .. } => "BundleTooLarge",
        TransferError::DigestMismatch { .. } => "DigestMismatch",
        TransferError::LengthMismatch { .. } => "LengthMismatch",
        TransferError::UnexpectedRef { .. } => "UnexpectedRef",
        TransferError::MissingPrerequisites { .. } => "MissingPrerequisites",
        TransferError::InvalidBundle { .. } => "InvalidBundle",
        TransferError::RefAlreadyExists { .. } | TransferError::BranchAlreadyExists { .. } => {
            "BranchCollision"
        }
        TransferError::BaselineUnavailable { .. } => "BaselineUnavailable",
        TransferError::InvalidTransferId { .. } | TransferError::Failed { .. } => "Internal",
    }
}

pub(super) fn parse_error_code(code: &str) -> Option<TransferErrorCode> {
    Some(match code {
        "NotGit" => TransferErrorCode::NotGit {},
        "UnbornHead" => TransferErrorCode::UnbornHead {},
        "Conflicted" => TransferErrorCode::Conflicted {},
        "UnsupportedSparseCheckout" => TransferErrorCode::UnsupportedSparseCheckout {},
        "NestedRepo" => TransferErrorCode::NestedRepo {},
        "UnsupportedSubmodule" => TransferErrorCode::UnsupportedSubmodule {},
        "MissingLfsContent" => TransferErrorCode::MissingLfsContent {},
        "PreviewChanged" => TransferErrorCode::PreviewChanged {},
        "ObjectFormatMismatch" => TransferErrorCode::ObjectFormatMismatch {},
        "BundleTooLarge" => TransferErrorCode::BundleTooLarge {},
        "InsufficientSpace" => TransferErrorCode::InsufficientSpace {},
        "DigestMismatch" => TransferErrorCode::DigestMismatch {},
        "LengthMismatch" => TransferErrorCode::LengthMismatch {},
        "UnexpectedRef" => TransferErrorCode::UnexpectedRef {},
        "MissingPrerequisites" => TransferErrorCode::MissingPrerequisites {},
        "InvalidBundle" => TransferErrorCode::InvalidBundle {},
        "AlreadyBound" => TransferErrorCode::AlreadyBound {},
        "BranchCollision" => TransferErrorCode::BranchCollision {},
        "SetupUncertain" => TransferErrorCode::SetupUncertain {},
        "SetupModifiedFiles" => TransferErrorCode::SetupModifiedFiles {},
        "BaselineUnavailable" => TransferErrorCode::BaselineUnavailable {},
        _ => TransferErrorCode::Internal {},
    })
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    let mut out = String::with_capacity(hash.len() * 2);
    for b in hash {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}
