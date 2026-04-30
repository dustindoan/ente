use crate::Result;
use crate::api::client::ApiClient;
use crate::api::methods::ApiMethods;
use crate::commands::export::{
    decrypt_collection_key, decrypt_file_key, decrypt_file_metadata, decrypt_shared_collection_key,
};
use crate::models::{account::Account, metadata::FileType};
use crate::storage::Storage;
use base64::Engine;
use chrono::{DateTime, SecondsFormat};
use ente_core::crypto;
use serde::Serialize;
use std::collections::HashMap;
use std::io::{self, Write};

/// Format a microsecond Unix timestamp as RFC3339 (seconds resolution, UTC).
/// Matches the Go list command's date format for downstream-compatibility.
fn micros_to_rfc3339(micros: Option<i64>) -> Option<String> {
    DateTime::from_timestamp_micros(micros?)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Secs, true))
}

/// Public-facing JSON shape for the list command. Hides crypto-internal fields
/// (encrypted_key, key_decryption_nonce, decryption_header) and surfaces only
/// what scripting consumers need: identity, content hash for dedup, timestamps,
/// type, size, location.
#[derive(Serialize)]
struct ListedFile {
    id: i64,
    #[serde(rename = "ownerID")]
    owner_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(rename = "fileType")]
    file_type: String,
    #[serde(rename = "fileSize", skip_serializing_if = "Option::is_none")]
    file_size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hash: Option<String>,
    #[serde(rename = "creationTime", skip_serializing_if = "Option::is_none")]
    creation_time: Option<String>,
    #[serde(rename = "modificationTime", skip_serializing_if = "Option::is_none")]
    modification_time: Option<String>,
    #[serde(rename = "lastUpdateTime")]
    last_update_time: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    latitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    longitude: Option<f64>,
}

/// Run the list command, dumping decrypted file metadata as newline-delimited
/// JSON on stdout. No file content is downloaded.
///
/// `since`: optional Unix-microsecond floor for incremental sync. When set, only
/// files with `updation_time > since` are returned. Both server fetch and
/// per-file decryption are skipped for older files, making it cheap to poll for
/// new uploads on a large library.
pub async fn run_list(account_email: Option<String>, since: Option<i64>) -> Result<()> {
    crypto::init()?;

    let config_dir = crate::utils::get_cli_config_dir()?;
    let db_path = config_dir.join("ente.db");
    let storage = Storage::new(&db_path)?;

    let all_accounts = storage.accounts().list()?;
    let accounts: Vec<Account> = if let Some(email) = account_email {
        all_accounts
            .into_iter()
            .filter(|a| a.email == email)
            .collect()
    } else {
        all_accounts
    };

    if accounts.is_empty() {
        eprintln!("No accounts. Add an account using `account add` first.");
        return Ok(());
    }

    for account in accounts {
        if let Err(e) = list_account(&storage, &account, since).await {
            eprintln!("Failed to list {}: {}", account.email, e);
        }
    }
    Ok(())
}

async fn list_account(storage: &Storage, account: &Account, since: Option<i64>) -> Result<()> {
    let secrets = storage
        .accounts()
        .get_secrets(account.user_id, account.app)?
        .ok_or_else(|| crate::Error::NotFound("Account secrets not found".into()))?;

    let api_client = ApiClient::new_with_client_package(
        Some(account.endpoint.clone()),
        account.app.client_package(),
    )?;
    let token = base64::engine::general_purpose::URL_SAFE.encode(&secrets.token);
    api_client.add_token(&account.email, &token);
    let api = ApiMethods::new(&api_client);

    let master_key = &secrets.master_key;
    let secret_key = &secrets.secret_key;
    let public_key = &secrets.public_key;

    eprintln!("[{}] Fetching collection metadata...", account.email);
    let collections = api.get_collections(&account.email, 0).await?;

    // Decrypt each non-deleted collection's key once
    let mut collection_keys: HashMap<i64, Vec<u8>> = HashMap::new();
    for collection in &collections {
        if collection.is_deleted {
            continue;
        }
        let key = match collection.key_decryption_nonce.as_ref() {
            Some(nonce) => decrypt_collection_key(
                &collection.encrypted_key,
                nonce,
                master_key,
                secret_key,
            ),
            None => {
                decrypt_shared_collection_key(&collection.encrypted_key, public_key, secret_key)
            }
        };
        match key {
            Ok(k) => {
                collection_keys.insert(collection.id, k);
            }
            Err(e) => log::warn!(
                "Skip collection {}: failed to decrypt key: {}",
                collection.id,
                e
            ),
        }
    }
    eprintln!(
        "[{}] {} collections (decryptable: {})",
        account.email,
        collections.len(),
        collection_keys.len()
    );

    // Fetch files per album, paginated. Dedup by file.id since a file can
    // appear in multiple albums and we want one record per file. When `since`
    // is set, the diff API filters server-side: it only returns files whose
    // updation_time is strictly greater than the cursor — a key efficiency for
    // incremental sync against a large library.
    let mut files_by_id: HashMap<i64, crate::api::models::File> = HashMap::new();
    for collection_id in collection_keys.keys() {
        let mut since_time: i64 = since.unwrap_or(0);
        loop {
            let (files, has_more) = api
                .get_collection_files(&account.email, *collection_id, since_time)
                .await?;
            for f in &files {
                if f.updation_time > since_time {
                    since_time = f.updation_time;
                }
            }
            for f in files {
                if !f.is_deleted {
                    files_by_id.insert(f.id, f);
                }
            }
            if !has_more {
                break;
            }
        }
    }
    eprintln!(
        "[{}] {} files; decrypting metadata...",
        account.email,
        files_by_id.len()
    );

    // Decrypt each file's metadata and emit JSON to stdout
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut emitted = 0usize;
    let mut skipped = 0usize;

    for file in files_by_id.values() {
        let collection_key = match collection_keys.get(&file.collection_id) {
            Some(k) => k,
            None => {
                skipped += 1;
                continue;
            }
        };
        let file_key = match decrypt_file_key(
            &file.encrypted_key,
            &file.key_decryption_nonce,
            collection_key,
        ) {
            Ok(k) => k,
            Err(e) => {
                log::debug!("Skip file {}: decrypt key failed: {}", file.id, e);
                skipped += 1;
                continue;
            }
        };
        let metadata = match decrypt_file_metadata(file, &file_key) {
            Ok(Some(m)) => m,
            _ => {
                skipped += 1;
                continue;
            }
        };

        let file_type_str = match metadata.get_file_type() {
            FileType::Image => "image",
            FileType::Video => "video",
            FileType::LivePhoto => "livePhoto",
            _ => "unknown",
        };

        // Composite hash for live photos (image:video pair), single hash otherwise
        let hash = match metadata.get_file_type() {
            FileType::LivePhoto => match (&metadata.image_hash, &metadata.video_hash) {
                (Some(ih), Some(vh)) => Some(format!("{ih}:{vh}")),
                _ => metadata.hash.clone(),
            },
            _ => metadata.hash.clone(),
        };

        let listed = ListedFile {
            id: file.id,
            owner_id: file.owner_id,
            title: metadata.title.clone(),
            file_type: file_type_str.to_string(),
            file_size: file.info.as_ref().and_then(|i| i.file_size),
            hash,
            creation_time: micros_to_rfc3339(metadata.creation_time),
            modification_time: micros_to_rfc3339(metadata.modification_time),
            last_update_time: file.updation_time,
            latitude: metadata.latitude,
            longitude: metadata.longitude,
        };

        // Write JSON + newline. Bail gracefully on broken pipe (SIGPIPE).
        if serde_json::to_writer(&mut out, &listed).is_err() || writeln!(out).is_err() {
            return Ok(());
        }
        emitted += 1;
    }

    eprintln!(
        "[{}] Wrote {} files ({} skipped)",
        account.email, emitted, skipped
    );
    Ok(())
}
