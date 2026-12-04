use anyhow::Result;
use clap::{Parser, Subcommand};
use chasm_core::channel::ChannelPaths;

#[derive(Parser)]
#[command(name = "chasm", about = "Agent session manager")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Inspect and control chasm from scripts, agents and tests
    #[command(subcommand)]
    Ctl(Ctl),
}

#[derive(Subcommand)]
enum Ctl {
    /// Print the resolved channel and its directories
    Channel,
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Ctl(Ctl::Channel) => {
            let paths = ChannelPaths::current()?;
            println!("channel={}", paths.channel);
            println!("data_dir={}", paths.data_dir.display());
            println!("runtime_dir={}", paths.runtime_dir.display());
        }
    }
    Ok(())
}
