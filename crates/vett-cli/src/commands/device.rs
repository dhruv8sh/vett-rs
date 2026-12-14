//! `vett device`: pair phones with the daemon over the local network.

use vett_api::{DeviceDto, DevicePairingDto, DevicePairingReq, group_code, routes};

use super::CmdResult;
use crate::cli::DeviceCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: DeviceCommand) -> CmdResult {
    match command {
        DeviceCommand::Pair {
            write,
            launch,
            name,
        } => {
            let p: DevicePairingDto = ctx
                .client
                .post(
                    routes::DEVICES_PAIRING,
                    &DevicePairingReq {
                        name,
                        write,
                        launch,
                    },
                )
                .await?;
            if ctx.json {
                output::print_json(&p);
                return Ok(());
            }
            out!("In the vett app on your phone, enter:");
            out!("");
            match p.addresses.first() {
                Some(addr) => out!("  address  {addr}"),
                None => out!(
                    "  address  (this machine's LAN address):{}",
                    vett_api::DEFAULT_PORT
                ),
            }
            out!("  code     {}", group_code(&p.code));
            out!("");
            out!(
                "The code works once, for {} minutes. The phone {}.",
                p.expires_in_secs / 60,
                if launch {
                    "may read, act, and start reviews and agent sessions on this computer"
                } else if write {
                    "may read and act (post and cancel reviews, cancel builds, change tasks)"
                } else {
                    "may only read; pair with --write to let it act"
                }
            );
            out!(
                "Phone and computer must be on the same network; a firewall must allow TCP port {}.",
                vett_api::DEFAULT_PORT
            );
            Ok(())
        }
        DeviceCommand::List => {
            let devices: Vec<DeviceDto> = ctx.client.get(routes::DEVICES).await?;
            if ctx.json {
                output::print_json(&devices);
            } else if devices.is_empty() {
                out!("no paired devices (pair one with `vett device pair`)");
            } else {
                for d in devices {
                    out!("{}  {}  {}  paired {}", d.id, d.name, d.scope, d.created_at);
                }
            }
            Ok(())
        }
        DeviceCommand::Revoke { device } => {
            let d: DeviceDto = ctx.client.delete(&routes::device(&device)).await?;
            if ctx.json {
                output::print_json(&d);
            } else {
                out!("unpaired {} ({})", d.name, d.id);
            }
            Ok(())
        }
    }
}
