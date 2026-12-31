//! `vett device`: let phones use the daemon over the local network, and pair them.

use vett_api::{
    DeviceAccessDto, DeviceAccessReq, DeviceDto, DevicePairingDto, DevicePairingReq, PairLink,
    group_code, routes,
};

use super::CmdResult;
use crate::cli::DeviceCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: DeviceCommand) -> CmdResult {
    match command {
        DeviceCommand::Enable { port } => access(ctx, true, port).await,
        DeviceCommand::Disable => access(ctx, false, None).await,
        DeviceCommand::Pair {
            write,
            launch,
            name,
        } => {
            let req = DevicePairingReq {
                name,
                write,
                launch,
            };
            pair(ctx, &req).await
        }
        DeviceCommand::List => list(ctx).await,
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

async fn access(ctx: &Ctx, enabled: bool, port: Option<u16>) -> CmdResult {
    let req = DeviceAccessReq { enabled, port };
    let now: DeviceAccessDto = ctx.client.put(routes::DEVICES_ACCESS, &req).await?;
    if ctx.json {
        output::print_json(&now);
    } else if now.enabled {
        out!(
            "listening for paired devices on {}",
            at(&now.addresses, now.port)
        );
        out!("A firewall must allow TCP port {}.", now.port);
        out!("Pair a phone with `vett device pair`.");
    } else {
        out!("no device can connect any more; paired ones stay paired");
    }
    Ok(())
}

fn at(addresses: &[String], port: u16) -> String {
    match addresses.first() {
        Some(addr) => addr.clone(),
        None => format!("(this machine's LAN address):{port}"),
    }
}

async fn pair(ctx: &Ctx, req: &DevicePairingReq) -> CmdResult {
    let p: DevicePairingDto = ctx.client.post(routes::DEVICES_PAIRING, req).await?;
    if ctx.json {
        output::print_json(&p);
        return Ok(());
    }
    if let Some(address) = p.addresses.first() {
        let link = PairLink {
            address: address.clone(),
            fingerprint: p.fingerprint.clone(),
            code: p.code.clone(),
        };
        out!("Open this link on the phone, or paste it into the vett app:");
        out!("");
        out!("  {link}");
        out!("");
        out!("Or type these there:");
    } else {
        out!("In the vett app on the phone, enter:");
    }
    let now: DeviceAccessDto = ctx.client.get(routes::DEVICES_ACCESS).await?;
    out!("");
    out!("  address  {}", at(&p.addresses, now.port));
    out!("  code     {}", group_code(&p.code));
    out!("");
    out!(
        "The code works once, for {} minutes. The phone {}.",
        p.expires_in_secs / 60,
        if req.launch {
            "may read, act, and start coding agents on this computer"
        } else if req.write {
            "may read and act: run the packages' actions, which change things"
        } else {
            "may only read; pair with --write to let it act"
        }
    );
    out!("Phone and computer must be on the same network.");
    Ok(())
}

async fn list(ctx: &Ctx) -> CmdResult {
    let devices: Vec<DeviceDto> = ctx.client.get(routes::DEVICES).await?;
    if ctx.json {
        output::print_json(&devices);
        return Ok(());
    }
    if devices.is_empty() {
        out!("no paired devices (pair one with `vett device pair`)");
    }
    for d in &devices {
        out!("{}  {}  {}  paired {}", d.id, d.name, d.scope, d.created_at);
    }
    let now: DeviceAccessDto = ctx.client.get(routes::DEVICES_ACCESS).await?;
    if !now.enabled {
        out!("devices may not connect; turn it on with `vett device enable`");
    }
    Ok(())
}
