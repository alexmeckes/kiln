use crate::{Cli, CliError, Command, execute};
use clap::{Parser, error::ErrorKind};

pub fn main_entry() {
    let mut protocol_stdout = false;
    let result = match Cli::try_parse() {
        Ok(cli) => {
            protocol_stdout = matches!(&cli.command, Command::Mcp { .. });
            execute(cli)
        }
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            error.print().expect("print CLI help");
            return;
        }
        Err(error) => Err(CliError::new(
            "invalid_arguments",
            error.to_string(),
            serde_json::Value::Null,
        )),
    };
    if protocol_stdout {
        if let Err(error) = result {
            eprintln!("{}", serde_json::json!({"error":error}));
            std::process::exit(1);
        }
        return;
    }
    let (value, success) = match result {
        Ok(value) => (serde_json::json!({ "ok": true, "result": value }), true),
        Err(error) => (serde_json::json!({ "ok": false, "error": error }), false),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&value).expect("JSON response serialization")
    );
    if !success {
        std::process::exit(1);
    }
}
