use clap::Args;

#[derive(Args)]
pub struct ListCommand {
    /// Email of specific account to list (lists all if not specified)
    #[arg(long)]
    pub account: Option<String>,

    /// Only list files with updation_time > this Unix microsecond timestamp.
    /// Use the `lastUpdateTime` field from a previous list call as a cursor for
    /// efficient incremental sync (skips both server fetch and client-side
    /// decryption for unchanged files).
    #[arg(long)]
    pub since: Option<i64>,
}
