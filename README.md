# ServerDock

**Developer preview · 0.2.0-dev.2 · Windows**

ServerDock is a desktop management panel for locally hosted Minecraft Java servers. It combines server creation, console, monitoring, configuration, backups and optional private multiplayer sharing in one place. The application is built with Rust, Tauri, React and TypeScript.

[Project website](https://rextan181-prog.github.io/ServerDock/) · [Source repository](https://github.com/rextan181-prog/ServerDock)

## What the preview implements

- Exact Minecraft and server software selection: Vanilla, Paper, Purpur, Fabric, Forge and NeoForge. Version, Java, integrity and compatibility checks precede installation.
- Modrinth and CurseForge modpack browsing, server-pack selection, and preparation with the matching server software in an isolated staging folder.
- Modpack file lock, update preview, offline update, verified backup and rollback. In-place updates require the same exact game and loader/core compatibility.
- Existing-server import, server diagnostics, terminal and resource monitoring, graphical `server.properties`, read-only saved player inventory, and explicit player administration.
- Profiles, backups and restore, safe templates and explicit offline world cloning.
- Optional Porthole Standalone 4.x integration for private sessions with a verified local game port. Sharing is off by default.
- Paper/Purpur TPS/MSPT probes, bounded opt-in crash recovery and diagnostics. Unsupported providers do not display fabricated tick measurements.

## CurseForge integration

The goal is to help a local server administrator find a Minecraft modpack, inspect compatible versions and prepare the official server pack and matching server software without manually collecting files. Relevant source is in [`src-tauri/src/modpacks.rs`](src-tauri/src/modpacks.rs), [`src-tauri/src/modpack_updates.rs`](src-tauri/src/modpack_updates.rs) and [`src/components/modals/ModpackCatalog.tsx`](src/components/modals/ModpackCatalog.tsx).

CurseForge features require authorized API access and a valid key. A key is entered by the operator for the current catalog session and sent to the official CurseForge API; it is not embedded in this repository or saved in project profiles. ServerDock does not rehost or redistribute modpack archives, bypass author download restrictions or claim affiliation with CurseForge. Browsing catalog responses are not stored as a persistent catalog. An installed pack has a local lockfile retaining its provider/project/version IDs, name, compatibility metadata, optional-file choices, and managed relative file paths, sizes and hashes for verification, update preview and rollback. This limited metadata retention and the entire integration remain subject to CurseForge review, approval and applicable terms. If an official server pack or permitted download is unavailable, the application explains the limitation instead of substituting an incompatible pack. API approval and end-to-end testing are still pending.

## Build and verification

A Windows development environment with Node.js, npm, a compatible Rust toolchain, Microsoft C++ Build Tools, and WebView2 is required. Third-party dependencies and game server software are obtained separately.

```powershell
npm ci
npm run build
npm run tauri -- build --no-bundle --no-sign --ci -- --locked
```

The `0.2.0-dev.2` source was validated with TypeScript/Vite, locked Cargo checks, 99 passing Rust fixture tests, strict Clippy and mocked browser UI checks on Windows. The desktop identifier is `com.serverdock.desktop.qa`, intentionally separate from an earlier installation. The public repository contains source only, not a packaged or signed release.

**Important:** this is a developer preview. Actual Minecraft launches, provider downloads, Forge/NeoForge installer execution and Porthole host/guest connections still need live end-to-end validation. The dev.2 update replaces the earlier 128 MiB compressed pack-archive restriction with streamed disk staging up to 4 GiB, with independent manifest, ZIP directory, expanded-size and integrity limits, progress and cancellation. A local archive above the former cap and 3/4 GiB size-declaration fixtures passed; real multi-gigabyte provider downloads still require end-to-end testing. Test with a new disposable server folder before using real worlds. Back up your data. Follow the Minecraft EULA and the terms of each platform; installer execution, EULA acceptance, moderation, or sharing require explicit operator action. The application does not automatically configure the router or firewall.

## Data and network behavior

Server state and profiles are local. Catalog requests use the official provider endpoints and permitted download hosts. The optional external-IP and port-check controls contact ipify and ifconfig.co when requested; those services receive ordinary connection metadata. Optional Porthole sessions require a separately installed verified standalone distribution. No provider credentials, player data, worlds, local settings, logs, build binaries or private QA artifacts are included here.

## Project status and rights

This source snapshot is published for review. No new project-wide license grant is made by this publication; third-party dependencies and services remain subject to their own terms. ServerDock is an independent project and is not affiliated with Mojang, Microsoft, CurseForge, Modrinth, PaperMC or Porthole.

## По-русски

ServerDock — локальная панель управления серверами Minecraft Java для Windows: создание сервера, точный выбор ядра и модпака, консоль, настройки, игроки, резервные копии, мониторинг и опциональный приватный доступ через Porthole. Это предварительная версия для разработки. Реальные загрузки, сетевые подключения и запуск серверов ещё требуют проверки. Не используйте ценный мир без резервной копии. В репозитории только исходники.