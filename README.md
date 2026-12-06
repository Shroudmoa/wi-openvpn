# wi-openvpn

![Rust](https://img.shields.io/badge/Rust-1.85%2B-000?style=flat-square&logo=rust&logoColor=white)
![TUI](https://img.shields.io/badge/TUI-ratatui-2ea44f?style=flat-square)
![OpenVPN](https://img.shields.io/badge/OpenVPN-Noise%20IK%20%2F%20ChaCha20-88171a?style=flat-square)
![Mode](https://img.shields.io/badge/data-example--driven-6f42c1?style=flat-square)

Minimal terminal dashboard for learning **OpenVPN** by doing / seeing — practical, example-driven, no live packet capture.

## Goals

- Replicate the panel-by-panel teaching structure of the original `wi-ipsec` TUI, but for OpenVPN instead of IPsec / IKEv2.
- Keep the same interaction model and visual language while swapping in OpenVPN-specific information.
- Grow the widget set one milestone at a time, starting from the OpenVPN flow / examples panel.

## Run

```bash
cd wi-openvpn
cargo run
```

## Panels

- **Flow** — OpenVPN handshake / transport walkthroughs with real config + packet field examples.
- **Packet Lab** — embedded OpenVPN samples decoded locally (message layout + packet map).
- **Session / State** — interactive connection lifecycle (what keys/indexes exist, what is encrypted, why).
- **Config Match** — OpenVPN vs the platform's config tooling side-by-side + must-match checklist.
- **Failure Lab** — real break cases (no handshake, no traffic, DNS, MTU, NAT, roaming …) + logs / fixes.

## Controls

- `Tab` / `1-9` — switch panel focus
- `n` / `p` (or arrows) — step / next-prev sample
- `[` / `]` — scenario / case
- `q` — quit

> Example data: `assets/openvpn_examples.toml` (extendable). Decoder uses embedded synthetic samples.

## Status

- **V1:** all five OpenVPN widgets are present, mirroring the OpenVPN panel structure.
- Next milestone: live capture / interface monitoring integrations, if desired.
