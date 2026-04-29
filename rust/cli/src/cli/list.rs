use clap::Args;

#[derive(Args)]
pub struct ListCommand {
    /// Email of specific account to list (lists all if not specified)
    #[arg(long)]
    pub account: Option<String>,
}
