use chasm_core::channel::{Channel, ChannelPaths};
use chasm_protocol::secret::{Label, Reply};
use std::{io::ErrorKind, process::ExitCode};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Wait up to ten minutes and print only the file path. Both arguments are public.
    Request {
        name: String,
        #[arg(long)]
        purpose: String,
    },
}

fn request(label: Label) -> Option<Reply> {
    let channel = Channel::parse(&std::env::var("CHASM_CHANNEL").ok()?).ok()?;
    let session = std::env::var("CHASM_SESSION").ok()?.parse().ok()?;
    let paths = ChannelPaths::current().ok()?;
    if paths.channel != channel {
        return None;
    }
    let connection = chasm_client::ctl::Session::connect(&paths).ok()?;
    Some(
        connection
            .secret(session, label)
            .unwrap_or_else(|e| match e.kind() {
                ErrorKind::TimedOut | ErrorKind::WouldBlock => Reply::Timeout,
                _ => Reply::Cancelled,
            }),
    )
}

pub fn run(Command::Request { name, purpose }: Command) -> ExitCode {
    let label = Label { name, purpose };
    if !label.valid() {
        eprintln!("invalid public name or purpose");
        return 2.into();
    }
    let (code, message) = match request(label).unwrap_or(Reply::Failed) {
        Reply::Path(path) => {
            println!("{path}");
            return ExitCode::SUCCESS;
        }
        Reply::Declined => (3, "secret request declined"),
        Reply::Timeout => (4, "secret request timed out"),
        Reply::Cancelled => (5, "secret request cancelled or disconnected"),
        Reply::Busy => (6, "a secret request is already pending"),
        _ => (1, "secret request unavailable in this session"),
    };
    eprintln!("{message}");
    code.into()
}
