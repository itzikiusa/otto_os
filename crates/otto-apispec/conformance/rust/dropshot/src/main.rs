use dropshot::{ConfigDropshot, ConfigLogging, ConfigLoggingLevel, ServerBuilder};

#[tokio::main]
async fn main() -> Result<(), String> {
    let log = ConfigLogging::StderrTerminal { level: ConfigLoggingLevel::Warn }.to_logger("boatshed").map_err(|e| e.to_string())?;
    let config = ConfigDropshot { bind_address: "127.0.0.1:8080".parse().unwrap(), ..Default::default() };
    ServerBuilder::new(boatshed::api(), (), log).config(config).start().map_err(|e| e.to_string())?.await
}
