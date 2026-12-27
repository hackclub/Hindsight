//! Device-code flow against the Hindsight server: `hindsight-daemon login` in a terminal, and
//! the app's Sign in button through the local API (`account`).

use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use hindsight_core::api::{
    DeviceCodeRequest, DeviceCodeResponse, DeviceErrorBody, DeviceTokenError, DeviceTokenRequest,
    DeviceTokenResponse,
};

use crate::config::{Config, Device};

pub async fn login(
    cfg: &Config,
    server_override: Option<String>,
    open_browser: bool,
) -> Result<()> {
    let server = server_override
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| cfg.server_url.clone());
    let client = crate::sync::client()?;

    let code = request_code(&client, &server).await?;
    println!(
        "To link this device, open:\n\n    {}\n",
        code.verification_uri
    );
    println!("and enter the code:  {}\n", code.user_code);
    // Best effort: pre-filled link in the default browser.
    if open_browser && open::that(&code.verification_uri_complete).is_err() {
        println!("(could not open a browser automatically)");
    }
    println!("Waiting for approval...");

    let device = wait_for_approval(&client, &server, &code).await?;
    device.save(cfg)?;
    println!(
        "Logged in as {}. Syncing starts with `hindsight-daemon run`.",
        device.username
    );
    Ok(())
}

/// Ask the server for a code the person approves in their browser.
pub async fn request_code(client: &reqwest::Client, server: &str) -> Result<DeviceCodeResponse> {
    client
        .post(format!("{server}/device/code"))
        .json(&DeviceCodeRequest {
            device_name: hostname(),
            platform: std::env::consts::OS.to_string(),
        })
        .send()
        .await
        .with_context(|| format!("contacting {server}"))?
        .error_for_status()
        .context("server refused the device-code request")?
        .json()
        .await
        .context("decoding the device-code response")
}

/// Poll until the code is approved and return this device's credentials (not yet saved).
pub async fn wait_for_approval(
    client: &reqwest::Client,
    server: &str,
    code: &DeviceCodeResponse,
) -> Result<Device> {
    let deadline = Instant::now() + Duration::from_secs(code.expires_in);
    let mut interval = Duration::from_secs(code.interval.max(1));
    loop {
        if Instant::now() >= deadline {
            bail!("the code expired before it was approved; sign in again");
        }
        tokio::time::sleep(interval).await;

        let sent = client
            .post(format!("{server}/device/token"))
            .json(&DeviceTokenRequest {
                device_code: code.device_code.clone(),
            })
            .send()
            .await;
        // Wi-Fi drops and servers restart while you're in the browser. The code still holds,
        // so ask again until it expires.
        let resp = match sent {
            Ok(r) if r.status().is_server_error() => {
                tracing::debug!("asking about the sign in: HTTP {}", r.status());
                continue;
            }
            Ok(r) => r,
            Err(e) => {
                tracing::debug!("asking about the sign in: {e}");
                continue;
            }
        };

        if resp.status().is_success() {
            let tok: DeviceTokenResponse = resp.json().await?;
            return Ok(Device {
                server_url: server.to_string(),
                api_key: tok.api_key,
                device_id: tok.device_id,
                username: tok.username,
                slack_id: tok.slack_id,
            });
        }

        match resp.json::<DeviceErrorBody>().await.map(|b| b.error) {
            Ok(DeviceTokenError::AuthorizationPending) => {}
            Ok(DeviceTokenError::SlowDown) => interval += Duration::from_secs(5),
            Ok(DeviceTokenError::ExpiredToken) => bail!("the code expired; sign in again"),
            Ok(DeviceTokenError::AccessDenied) => bail!("sign-in was denied"),
            Err(e) => bail!("unexpected response from server: {e}"),
        }
    }
}

/// The name the device is listed under in Settings. An app started from Finder, the Dock or a
/// desktop launcher has none of these variables, so on macOS and Linux ask the system.
fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .or_else(|_| std::env::var("HOST"))
        .ok()
        .or_else(system_name)
        .unwrap_or_else(|| "unknown-device".to_string())
}

/// macOS: the name from System Settings > General > Sharing ("Jane's MacBook Pro").
/// Elsewhere: the host name.
fn system_name() -> Option<String> {
    let (cmd, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("scutil", &["--get", "ComputerName"])
    } else {
        ("hostname", &[])
    };
    let out = std::process::Command::new(cmd).args(args).output().ok()?;
    let name = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !name.is_empty()).then_some(name)
}
