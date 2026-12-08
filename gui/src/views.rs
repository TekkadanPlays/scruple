//! Modern, responsive desktop views for `scruple-gui`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread;

use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Layout, Margin, Pos2,
    RichText, Sense, Stroke, Ui, Vec2,
};

use scruple::crypto::{format_address, parse_address, Hash32};
use scruple::p2p::PeerDirection;
use scruple::params::{
    ADDR_VERSION_MULTISIG_SQISIGN_L1, ADDR_VERSION_SQISIGN_L1, BLOCK_REWARD, DUST_FLOOR,
    MAX_BLOCK_SIZE, MAX_MEMPOOL_BYTES, MAX_MULTISIG_KEYS, MIN_RELAY_FEE_PER_BYTE, NetworkParams,
    SYMBOL, TICKER,
};
use scruple::rpc::SpendableUtxo;

use crate::explorer;
use crate::icons::{paint_icon, paint_scruple_emblem, Icon};
use crate::inspector::CoinInspectorAction;
use crate::ledger_ui::{
    master_detail_split, render_locked_header, render_locked_row, resolve_tracks,
    tabular_xsl_label, ColSpec, LEDGER_COL_GAP, LEDGER_PAD_X,
};
use crate::multisig::{self, format_output_addr};
use crate::snapshot::{merge_history_rows, ChainTxHistoryRow, HistoryKind, UiSnapshot};
use crate::theme::{font_bold, font_semibold, Palette};
use crate::ui_kit::{
    action_button, card, card_eyebrow, compact_card, explorer_link, explorer_link_wrap, hairline,
    icon_button, inset_well, metric_tile_grid, nav_item, pill_badge, progress_bar, qr_card,
    scruple_label, search_input, section_heading, segmented_control, small_pill_button, status_dot,
    status_pill, tx_direction_icon, ButtonTone, MetricTile,
};
use crate::{
    fmt_grains, fmt_time, fmt_xsl, fmt_xsl_sym, outpoint_key, parse_scruples, short, AddrFilter,
    AddrHashLookup, Dialog, NodeSubView, ScrupleApp, Tab,
};

pub(crate) fn fit_str_middle(s: &str, col_w: f32, char_px: f32, min_keep: usize) -> String {
    let max_chars = ((col_w / char_px).floor() as usize).max(min_keep.saturating_mul(2) + 1);
    if s.len() <= max_chars {
        s.to_string()
    } else {
        let keep = ((max_chars.saturating_sub(1)) / 2).max(min_keep);
        short(s, keep)
    }
}

pub(crate) fn fmt_duration_compact(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else if secs < 86_400 {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}d {}h", secs / 86_400, (secs % 86_400) / 3600)
    }
}

fn history_kind_style(kind: HistoryKind, p: &Palette) -> (Icon, Color32) {
    match kind {
        HistoryKind::Mined => (Icon::Cpu, p.warning),
        HistoryKind::Received => (Icon::ArrowDownLeft, p.success),
        HistoryKind::Sent => (Icon::ArrowUpRight, p.danger),
        HistoryKind::SelfTransfer => (Icon::Repeat, p.info),
    }
}

impl ScrupleApp {
    // ------------------------------------------------------------ sidebar navigation shell

    pub(crate) fn render_sidebar(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        let is_mining = self.miner.running.load(Ordering::Relaxed);
        let is_single = self.miner.single_running.load(Ordering::Relaxed);
        let init_dataset = self.miner.initializing_dataset.load(Ordering::Relaxed);

        let open_meta = {
            let guard = self.active_wallet.lock().unwrap();
            guard.as_ref().map(|aw| {
                let recv = aw.wallet.keys.iter().filter(|k| !k.is_change()).count();
                let chg = aw.wallet.keys.len() - recv;
                (aw.name.clone(), aw.path.clone(), aw.encrypted, recv, chg)
            })
        };

        let sidebar_frame = egui::Frame::new()
            .fill(p.bg_sidebar)
            .stroke(Stroke::new(1.0, p.border_subtle))
            .inner_margin(Margin::symmetric(14, 16));

        egui::Panel::left("scruple_sidebar")
            .resizable(false)
            .exact_size(252.0)
            .frame(sidebar_frame)
            .show(ui, |ui| {
                // 1. BRAND HEADER
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (emblem_r, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                    paint_scruple_emblem(ui.painter(), emblem_r.center(), 16.5);

                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            ui.label(
                                RichText::new("Scruple")
                                    .font(FontId::new(16.5, font_bold()))
                                    .color(p.text_primary),
                            );
                            let net_name = format!("{:?}", self.network).to_uppercase();
                            let net_col = match self.network {
                                scruple::params::Network::Mainnet => p.accent,
                                scruple::params::Network::Testnet => p.info,
                                scruple::params::Network::Devnet => p.warning,
                            };
                            pill_badge(ui, p, &net_name, net_col);
                        });
                        ui.label(
                            RichText::new(format!("{TICKER} · Post-Quantum Node"))
                                .font(FontId::new(11.0, FontFamily::Proportional))
                                .color(p.text_muted),
                        );
                    });
                });

                ui.add_space(12.0);

                // 2. ACTIVE WALLET SWITCHER CARD
                inset_well(ui, p, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal(|ui| {
                        card_eyebrow(ui, p, "Active Wallet");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if icon_button(ui, p, Icon::Refresh, 22.0, "Refresh wallet list")
                                .clicked()
                            {
                                self.refresh_wallet_list();
                            }
                            if icon_button(
                                ui,
                                p,
                                Icon::Import,
                                22.0,
                                "Import 24-word recovery phrase",
                            )
                            .clicked()
                            {
                                let direct = self
                                    .explicit_wallet_path
                                    .as_ref()
                                    .filter(|path| !path.exists())
                                    .cloned();
                                self.open_import_dialog(direct);
                            }
                            if icon_button(
                                ui,
                                p,
                                Icon::Plus,
                                22.0,
                                "Create new wallet (with BYOE)",
                            )
                            .clicked()
                            {
                                let direct = self
                                    .explicit_wallet_path
                                    .as_ref()
                                    .filter(|path| !path.exists())
                                    .cloned();
                                self.open_create_dialog(direct);
                            }
                        });
                    });

                    if self.wallets.is_empty() {
                        ui.label(
                            RichText::new("No wallets yet — click + or Import above.")
                                .font(FontId::new(11.5, FontFamily::Proportional))
                                .color(p.text_muted),
                        );
                    } else {
                        let current_label = match &open_meta {
                            Some((name, _, enc, _, _)) => {
                                if *enc {
                                    format!("{} (locked key)", short(name, 12))
                                } else {
                                    short(name, 14)
                                }
                            }
                            None => "Select wallet to unlock…".to_string(),
                        };

                        let mut to_open: Option<usize> = None;
                        egui::ComboBox::from_id_salt("sidebar_wallet_switcher")
                            .selected_text(
                                RichText::new(current_label)
                                    .font(FontId::new(12.5, font_semibold()))
                                    .color(if open_meta.is_some() {
                                        p.text_primary
                                    } else {
                                        p.text_muted
                                    }),
                            )
                            .width(ui.available_width())
                            .show_ui(ui, |ui| {
                                for (i, w) in self.wallets.iter().enumerate() {
                                    let is_open = open_meta.as_ref().is_some_and(|m| m.1 == w.path);
                                    let entry_lbl = if w.encrypted {
                                        format!("{} [locked]", short(&w.name, 14))
                                    } else {
                                        short(&w.name, 16)
                                    };
                                    if ui.selectable_label(is_open, entry_lbl).clicked() && !is_open {
                                        to_open = Some(i);
                                    }
                                }
                            });

                        if let Some(i) = to_open {
                            let w = self.wallets[i].clone();
                            if w.encrypted {
                                self.dialog = Some(Dialog::Unlock {
                                    name: w.name.clone(),
                                    path: w.path.clone(),
                                    passphrase: String::new(),
                                    error: None,
                                });
                            } else {
                                self.open_wallet_file(&w, None);
                            }
                        }

                        if let Some((name, path, encrypted, recv_cnt, chg_cnt)) = open_meta {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("{recv_cnt} recv · {chg_cnt} chg"))
                                        .font(FontId::new(11.0, FontFamily::Monospace))
                                        .color(p.text_muted),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if icon_button(
                                        ui,
                                        p,
                                        Icon::Trash,
                                        20.0,
                                        "Delete open wallet file",
                                    )
                                    .clicked()
                                    {
                                        self.dialog = Some(Dialog::DeleteWallet {
                                            name: name.clone(),
                                            path: path.clone(),
                                        });
                                    }
                                });
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                if small_pill_button(ui, p, "Rescan", Some(Icon::Refresh), None)
                                    .clicked()
                                {
                                    self.rescan_active_wallet();
                                }
                                if small_pill_button(ui, p, "Seed", Some(Icon::Key), None)
                                    .on_hover_text("View recovery phrase / seed backup")
                                    .clicked()
                                {
                                    self.open_backup_seed_dialog();
                                }
                                if encrypted {
                                    if small_pill_button(ui, p, "Lock", Some(Icon::Lock), None)
                                        .clicked()
                                    {
                                        self.close_active_wallet(true);
                                    }
                                } else if small_pill_button(
                                    ui,
                                    p,
                                    "Encrypt",
                                    Some(Icon::Lock),
                                    Some(p.accent),
                                )
                                .clicked()
                                {
                                    self.dialog = Some(Dialog::Encrypt {
                                        passphrase: String::new(),
                                        confirm: String::new(),
                                        error: None,
                                    });
                                }
                                if small_pill_button(ui, p, "Close", None, None).clicked() {
                                    self.close_active_wallet(false);
                                }
                            });
                        }
                    }
                });

                ui.add_space(10.0);

                let pool_active = self.miner.pool_active.load(Ordering::Relaxed);
                let mining_dot = if init_dataset {
                    Some(p.warning)
                } else if is_mining || is_single {
                    Some(p.success)
                } else {
                    None
                };
                let utxo_badge = snap
                    .wallet_balance
                    .map(|b| b.utxo_count)
                    .filter(|&n| n > 0)
                    .map(|n| n.to_string());
                let peer_badge = snap.peer_infos.len().to_string();

                // 3. GROUPED NAVIGATION RAIL (scroll-safe on shorter displays)
                let avail_h = (ui.available_height() - 62.0).max(120.0);
                egui::ScrollArea::vertical()
                    .id_salt("sidebar_nav_scroll")
                    .max_height(avail_h)
                    .show(ui, |ui| {
                        // GROUP 1: WALLET
                        card_eyebrow(ui, p, "Wallet");
                        ui.add_space(5.0);
                        ui.spacing_mut().item_spacing.y = 3.0;

                        if nav_item(
                            ui,
                            p,
                            self.tab == Tab::Overview,
                            Icon::Overview,
                            "Portfolio",
                            None,
                            None,
                        )
                        .clicked()
                        {
                            self.tab = Tab::Overview;
                        }
                        if nav_item(
                            ui,
                            p,
                            self.tab == Tab::Send,
                            Icon::Send,
                            "Send",
                            None,
                            None,
                        )
                        .clicked()
                        {
                            self.tab = Tab::Send;
                        }
                        if nav_item(
                            ui,
                            p,
                            self.tab == Tab::Receive,
                            Icon::Receive,
                            "Receive",
                            None,
                            None,
                        )
                        .clicked()
                        {
                            self.tab = Tab::Receive;
                        }
                        if nav_item(
                            ui,
                            p,
                            self.tab == Tab::Activity,
                            Icon::Activity,
                            "Activity",
                            None,
                            None,
                        )
                        .clicked()
                        {
                            self.tab = Tab::Activity;
                        }
                        if nav_item(
                            ui,
                            p,
                            matches!(self.tab, Tab::Coins | Tab::Addresses | Tab::Multisig),
                            Icon::Coins,
                            "Coins & Addresses",
                            utxo_badge.as_deref(),
                            None,
                        )
                        .clicked()
                        {
                            if !matches!(self.tab, Tab::Coins | Tab::Addresses | Tab::Multisig) {
                                self.tab = Tab::Coins;
                            }
                        }

                        ui.add_space(10.0);
                        card_eyebrow(ui, p, "Mining");
                        ui.add_space(5.0);

                        let pool_badge =
                            (!self.saved_pools.is_empty()).then(|| self.saved_pools.len().to_string());
                        if nav_item(
                            ui,
                            p,
                            matches!(self.tab, Tab::SoloMiner | Tab::Pool),
                            Icon::Cpu,
                            "Mining",
                            pool_badge.as_deref(),
                            mining_dot,
                        )
                        .clicked()
                        {
                            if !matches!(self.tab, Tab::SoloMiner | Tab::Pool) {
                                self.tab = if self.miner_pool_mode || (is_mining && pool_active) {
                                    Tab::Pool
                                } else {
                                    Tab::SoloMiner
                                };
                            }
                        }

                        ui.add_space(10.0);
                        card_eyebrow(ui, p, "Network");
                        ui.add_space(5.0);

                        if nav_item(
                            ui,
                            p,
                            matches!(self.tab, Tab::Node | Tab::Visualizer),
                            Icon::Node,
                            "Network",
                            Some(&peer_badge),
                            None,
                        )
                        .clicked()
                        {
                            if !matches!(self.tab, Tab::Node | Tab::Visualizer) {
                                self.tab = Tab::Node;
                            }
                        }
                    });

                // 4. SIDEBAR FOOTER: NODE STATUS PILL & THEME TOGGLE
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;

                    ui.horizontal(|ui| {
                        let (dot_col, sync_label) = if snap.header_height > snap.height {
                            (
                                p.warning,
                                format!("Sync {}/{}", snap.height, snap.header_height),
                            )
                        } else if snap.chain_busy {
                            (p.warning, format!("#{} Validating", snap.height))
                        } else {
                            (p.success, format!("#{} · {} peers", snap.height, snap.peer_infos.len()))
                        };

                        let pill_resp = egui::Frame::new()
                            .fill(p.bg_inset)
                            .stroke(Stroke::new(1.0, p.border_subtle))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(9, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    status_dot(
                                        ui,
                                        dot_col,
                                        snap.header_height > snap.height || snap.chain_busy,
                                    );
                                    ui.label(
                                        RichText::new(sync_label)
                                            .font(FontId::new(11.5, FontFamily::Monospace))
                                            .color(p.text_secondary),
                                    );
                                });
                            })
                            .response;
                        pill_resp.on_hover_text(format!(
                            "Embedded Full Node\nP2P: {}\nRPC: {} (.cookie)\nTip: {}\nSQIsign-L1 + RandomX",
                            snap.effective_listen_addr,
                            self.rpc_addr,
                            short(&snap.tip_hash, 10)
                        ));

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (ic, tip) = if self.theme.is_dark() {
                                (Icon::Sun, "Switch to Light theme")
                            } else {
                                (Icon::Moon, "Switch to Dark theme")
                            };
                            if icon_button(ui, p, ic, 28.0, tip).clicked() {
                                self.theme = self.theme.toggle();
                            }
                        });
                    });

                    hairline(ui, p);
                });
            });
    }

    // ------------------------------------------------------------ top page header

    pub(crate) fn render_page_header(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        let is_mining = self.miner.running.load(Ordering::Relaxed);
        let is_single = self.miner.single_running.load(Ordering::Relaxed);
        let hps = self.miner.hashrate.load(Ordering::Relaxed);
        let init_dataset = self.miner.initializing_dataset.load(Ordering::Relaxed);

        let (title, subtitle) = match self.tab {
            Tab::Overview => (
                "Portfolio",
                "Wallet balances, recent ledger activity, and embedded node status",
            ),
            Tab::Send => (
                "Send XSL",
                "Construct, preview, and sign SQIsign-L1 transactions with live fee tiers",
            ),
            Tab::Receive => (
                "Receive XSL",
                "Fresh even-index HD receiving addresses with scannable QR codes",
            ),
            Tab::Activity => (
                "Activity",
                "On-chain & pending mempool transaction ledger with inline inspector",
            ),
            Tab::Coins => (
                "Coins & Addresses",
                "Manage individual UTXOs, coin labels, freezes, and coin-control spends",
            ),
            Tab::Addresses => (
                "Coins & Addresses",
                "Hierarchical deterministic receive & change address book",
            ),
            Tab::Multisig => (
                "Coins & Addresses",
                "Derive xsl2: M-of-N vaults and coordinate PartialTx cosigning",
            ),
            Tab::SoloMiner => (
                "Mining",
                "RandomX CPU solo mining against your embedded full node with rotating payouts",
            ),
            Tab::Pool => (
                "Mining",
                "Pool profiles, payout threshold progress, connected workers, and round telemetry",
            ),
            Tab::Node => match self.node_sub_view {
                NodeSubView::Peers => (
                    "Network",
                    "Active P2P sessions, known peer book, ban list, and embedded node storage",
                ),
                NodeSubView::BlocksMempool => (
                    "Network",
                    "Recent blocks, live pending mempool queue, and fee rate presets",
                ),
            },
            Tab::Visualizer => (
                "Network",
                "60-block LWMA difficulty, network hashrate, solo odds radar, and supply distribution",
            ),
        };

        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(
                    RichText::new(title)
                        .font(FontId::new(22.0, font_bold()))
                        .color(p.text_primary),
                );
                ui.label(
                    RichText::new(subtitle)
                        .font(FontId::new(12.5, FontFamily::Proportional))
                        .color(p.text_secondary),
                );
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                if init_dataset {
                    status_pill(ui, p, "Init 2 GB Dataset…", p.warning, true);
                } else if is_mining {
                    status_pill(ui, p, &format!("Mining · {hps} H/s"), p.success, true);
                } else if is_single {
                    status_pill(ui, p, "Mining 1 Block…", p.success, true);
                } else if snap.chain_busy {
                    status_pill(ui, p, "Validating…", p.warning, true);
                } else {
                    status_pill(ui, p, "Node Ready", p.accent, false);
                }

                if snap.mempool_len > 0 {
                    pill_badge(ui, p, &format!("Mempool: {}", snap.mempool_len), p.info);
                }
            });
        });

        // Domain sub-navigation pills inside top header for consolidated multi-view workspaces
        if matches!(self.tab, Tab::Coins | Tab::Addresses | Tab::Multisig) {
            ui.add_space(10.0);
            let mut sub = self.tab;
            if segmented_control(
                ui,
                p,
                &mut sub,
                &[
                    (Tab::Coins, "Coins (UTXOs)"),
                    (Tab::Addresses, "Address Book"),
                    (Tab::Multisig, "Multisig Vaults"),
                ],
            ) {
                self.tab = sub;
            }
        } else if matches!(self.tab, Tab::SoloMiner | Tab::Pool) {
            ui.add_space(10.0);
            let mut sub = self.tab;
            if segmented_control(
                ui,
                p,
                &mut sub,
                &[(Tab::SoloMiner, "Solo Node"), (Tab::Pool, "Pool Mining")],
            ) {
                self.tab = sub;
                if !is_mining && !is_single {
                    self.miner_pool_mode = sub == Tab::Pool;
                }
            }
        } else if matches!(self.tab, Tab::Node | Tab::Visualizer) {
            ui.add_space(10.0);
            let mut net_sub = match self.tab {
                Tab::Visualizer => 2usize,
                _ => match self.node_sub_view {
                    NodeSubView::Peers => 0usize,
                    NodeSubView::BlocksMempool => 1usize,
                },
            };
            if segmented_control(
                ui,
                p,
                &mut net_sub,
                &[
                    (0, "Peers & Peer Book"),
                    (1, "Blocks & Mempool"),
                    (2, "Chain Visualizer"),
                ],
            ) {
                match net_sub {
                    0 => {
                        self.node_sub_view = NodeSubView::Peers;
                        self.tab = Tab::Node;
                    }
                    1 => {
                        self.node_sub_view = NodeSubView::BlocksMempool;
                        self.tab = Tab::Node;
                    }
                    _ => {
                        self.tab = Tab::Visualizer;
                    }
                }
            }
        }

        ui.add_space(12.0);
        hairline(ui, p);
        ui.add_space(16.0);
    }

    // ------------------------------------------------------------ tab: overview & miner

    pub(crate) fn tab_overview(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        let is_mining = self.miner.running.load(Ordering::Relaxed);
        let is_single = self.miner.single_running.load(Ordering::Relaxed);
        let hps = self.miner.hashrate.load(Ordering::Relaxed);
        let found = self.miner.blocks_found.load(Ordering::Relaxed);
        let init_dataset = self.miner.initializing_dataset.load(Ordering::Relaxed);
        let wallet_open = self.is_wallet_open();
        let wallet_meta = {
            let guard = self.active_wallet.lock().unwrap();
            guard.as_ref().map(|aw| (aw.name.clone(), aw.encrypted))
        };

        egui::ScrollArea::vertical()
            .id_salt("overview_scroll")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;

                // 1. HERO PORTFOLIO / WELCOME CARD
                if !wallet_open {
                    card(ui, p, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(12.0);
                            let (er, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                            paint_scruple_emblem(ui.painter(), er.center(), 27.0);
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new(format!("Welcome to Scruple ({SYMBOL} {TICKER})"))
                                    .font(FontId::new(22.0, font_bold()))
                                    .color(p.text_primary),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "Embedded validating full node, rotating-address RandomX solo miner,\n\
                                     and Sparrow-grade post-quantum SQIsign-L1 HD wallet.",
                                )
                                .font(FontId::new(13.5, FontFamily::Proportional))
                                .color(p.text_secondary),
                            );
                            ui.add_space(18.0);
                            ui.horizontal(|ui| {
                                let pair_w = 430.0_f32.min(ui.available_width());
                                let pad = ((ui.available_width() - pair_w) * 0.5).max(0.0);
                                ui.add_space(pad);
                                let direct = self
                                    .explicit_wallet_path
                                    .as_ref()
                                    .filter(|path| !path.exists())
                                    .cloned();
                                if action_button(
                                    ui,
                                    p,
                                    "Create New Wallet (BYOE)",
                                    Some(Icon::Plus),
                                    ButtonTone::Primary,
                                    true,
                                    false,
                                )
                                .clicked()
                                {
                                    self.open_create_dialog(direct.clone());
                                }
                                if action_button(
                                    ui,
                                    p,
                                    "Import 24-Word Phrase",
                                    Some(Icon::Import),
                                    ButtonTone::Secondary,
                                    true,
                                    false,
                                )
                                .clicked()
                                {
                                    self.open_import_dialog(direct);
                                }
                            });
                            ui.add_space(12.0);
                        });
                    });
                } else if let Some(bal) = snap.wallet_balance {
                    let total = bal
                        .spendable
                        .saturating_add(snap.frozen_balance)
                        .saturating_add(bal.immature)
                        .saturating_add(snap.unconfirmed_in_grains);

                    card(ui, p, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    card_eyebrow(ui, p, "Total Balance");
                                    if let Some((wname, enc)) = &wallet_meta {
                                        pill_badge(ui, p, wname, p.accent);
                                        if *enc {
                                            pill_badge(ui, p, "Encrypted", p.info);
                                        }
                                    }
                                    if snap.unconfirmed_in_grains > 0 {
                                        status_pill(
                                            ui,
                                            p,
                                            &format!(
                                                "Unconfirmed +{SYMBOL} {}",
                                                fmt_xsl(snap.unconfirmed_in_grains)
                                            ),
                                            p.warning,
                                            true,
                                        );
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    scruple_label(
                                        ui,
                                        p,
                                        &format!("{SYMBOL} {}", fmt_xsl(total)),
                                        FontId::new(34.0, font_bold()),
                                        p.text_primary,
                                    );
                                    ui.label(
                                        RichText::new(TICKER)
                                            .font(FontId::new(18.0, font_semibold()))
                                            .color(p.accent),
                                    );
                                });
                                ui.label(
                                    RichText::new(format!(
                                        "{} grains · {} active UTXO(s) at height #{}",
                                        fmt_grains(total),
                                        bal.utxo_count,
                                        snap.height
                                    ))
                                    .font(FontId::new(12.0, FontFamily::Monospace))
                                    .color(p.text_muted),
                                );
                            });

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if action_button(
                                    ui,
                                    p,
                                    "Receive",
                                    Some(Icon::Receive),
                                    ButtonTone::Secondary,
                                    true,
                                    false,
                                )
                                .clicked()
                                {
                                    self.tab = Tab::Receive;
                                }
                                if action_button(
                                    ui,
                                    p,
                                    "Send",
                                    Some(Icon::Send),
                                    ButtonTone::Primary,
                                    true,
                                    false,
                                )
                                .clicked()
                                {
                                    self.tab = Tab::Send;
                                }
                            });
                        });

                        ui.add_space(16.0);

                        // Metric tiles strip
                        let spendable_val = fmt_xsl_sym(bal.spendable);
                        let spendable_sub = format!("{} gr", fmt_grains(bal.spendable));
                        let unconf_val = format!("+{}", fmt_xsl_sym(snap.unconfirmed_in_grains));
                        let unconf_sub = match (
                            snap.unconfirmed_change_grains > 0,
                            snap.unconfirmed_received_grains > 0,
                        ) {
                            (true, true) => "change + incoming in mempool",
                            (true, false) => "change returning in mempool",
                            (false, true) => "incoming in mempool",
                            (false, false) => "in mempool",
                        };
                        let frozen_val = fmt_xsl_sym(snap.frozen_balance);
                        let frozen_sub = format!("{} coin(s)", snap.frozen_count);
                        let immature_val = fmt_xsl_sym(bal.immature);
                        let immature_sub = format!("{} gr", fmt_grains(bal.immature));
                        let pending_val = fmt_xsl_sym(bal.pending_outgoing);
                        let pending_sub = if bal.pending_outgoing > 0 {
                            format!("{} gr · in mempool", fmt_grains(bal.pending_outgoing))
                        } else {
                            format!("{} gr", fmt_grains(bal.pending_outgoing))
                        };
                        let coins_val = format!("{}", bal.utxo_count);
                        let coins_sub = format!("height #{}", snap.height);

                        let mut tiles = Vec::with_capacity(6);
                        tiles.push(MetricTile {
                            title: "Spendable",
                            value: &spendable_val,
                            subtitle: Some(&spendable_sub),
                            accent: p.success,
                        });
                        if snap.unconfirmed_in_grains > 0 {
                            tiles.push(MetricTile {
                                title: "Unconfirmed",
                                value: &unconf_val,
                                subtitle: Some(unconf_sub),
                                accent: p.warning,
                            });
                        }
                        if snap.frozen_count > 0 {
                            tiles.push(MetricTile {
                                title: "Frozen",
                                value: &frozen_val,
                                subtitle: Some(&frozen_sub),
                                accent: p.cyan,
                            });
                        }
                        tiles.push(MetricTile {
                            title: "Immature",
                            value: &immature_val,
                            subtitle: Some(&immature_sub),
                            accent: p.warning,
                        });
                        tiles.push(MetricTile {
                            title: "Pending Out",
                            value: &pending_val,
                            subtitle: Some(&pending_sub),
                            accent: p.info,
                        });
                        tiles.push(MetricTile {
                            title: "Coins (UTXOs)",
                            value: &coins_val,
                            subtitle: Some(&coins_sub),
                            accent: p.accent,
                        });

                        metric_tile_grid(ui, p, &tiles, 175.0);
                    });
                }

                // 2. COMPACT MINING STATUS STRIP (full Solo & Pool studios live under Mining workspace)
                compact_card(ui, p, |ui| {
                    let pool_active = self.miner.pool_active.load(Ordering::Relaxed);
                    let display_pool_mode = if is_mining {
                        pool_active
                    } else if is_single {
                        false
                    } else {
                        self.miner_pool_mode
                    };

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
                        let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint_icon(
                            ui.painter(),
                            ic_r,
                            Icon::Cpu,
                            if is_mining || is_single {
                                p.success
                            } else {
                                p.accent
                            },
                        );
                        ui.label(
                            RichText::new(if display_pool_mode {
                                "Pool Miner"
                            } else {
                                "Solo Node Miner"
                            })
                            .font(FontId::new(13.5, font_bold()))
                            .color(p.text_primary),
                        );

                        if init_dataset {
                            status_pill(ui, p, "Init 2 GB Dataset…", p.warning, true);
                        } else if is_mining {
                            status_pill(ui, p, &format!("Hashing · {hps} H/s"), p.success, true);
                        } else if is_single {
                            status_pill(ui, p, &format!("1-Block Mine · {hps} H/s"), p.success, true);
                        } else {
                            ui.label(
                                RichText::new(format!(
                                    "Idle · {} threads · {}",
                                    self.miner_threads,
                                    if self.miner_full_mem { "Full 2 GB" } else { "Light 256 MB" }
                                ))
                                .font(FontId::new(12.0, FontFamily::Monospace))
                                .color(p.text_muted),
                            );
                        }

                        if display_pool_mode {
                            if let Some(ps) = self.miner.pool_snapshot() {
                                if ps.connected {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} ok · {} rej · diff {}",
                                            ps.accepted_shares,
                                            ps.rejected_shares,
                                            ps.share_difficulty.max(1)
                                        ))
                                        .font(FontId::new(11.5, FontFamily::Monospace))
                                        .color(p.text_secondary),
                                    );
                                }
                            }
                        } else if found > 0 {
                            pill_badge(ui, p, &format!("{found} found"), p.success);
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if small_pill_button(
                                ui,
                                p,
                                "Open Mining Workspace ->",
                                Some(if display_pool_mode { Icon::Pool } else { Icon::Cpu }),
                                Some(p.accent),
                            )
                            .clicked()
                            {
                                self.tab = if display_pool_mode {
                                    Tab::Pool
                                } else {
                                    Tab::SoloMiner
                                };
                            }
                            if is_mining || is_single {
                                if small_pill_button(
                                    ui,
                                    p,
                                    "Stop",
                                    Some(Icon::Close),
                                    Some(p.danger),
                                )
                                .clicked()
                                {
                                    self.stop_background_miner();
                                }
                            }
                        });
                    });
                });

                // 3. BOTTOM TWO-COLUMN SPLIT: RECENT ACTIVITY + NODE SNAPSHOT
                let two_col = ui.available_width() >= 760.0;
                if two_col && wallet_open {
                    let avail = ui.available_width();
                    let col_gap = 14.0;
                    let left_w = (avail - col_gap) * 0.56;
                    let right_w = avail - col_gap - left_w;
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = col_gap;
                        ui.allocate_ui_with_layout(
                            Vec2::new(left_w, 0.0),
                            Layout::top_down(Align::LEFT),
                            |ui| self.render_overview_recent_activity(ui, snap, p),
                        );
                        ui.allocate_ui_with_layout(
                            Vec2::new(right_w, 0.0),
                            Layout::top_down(Align::LEFT),
                            |ui| self.render_overview_node_summary(ui, snap, p),
                        );
                    });
                } else {
                    if wallet_open {
                        self.render_overview_recent_activity(ui, snap, p);
                    }
                    self.render_overview_node_summary(ui, snap, p);
                }

                ui.add_space(16.0);
            });
    }

    fn render_overview_recent_activity(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        let local_hist = self
            .active_wallet
            .lock()
            .unwrap()
            .as_ref()
            .map(|aw| aw.wallet.tx_history.clone())
            .unwrap_or_default();
        let merged = merge_history_rows(&snap.chain_history, &local_hist);

        card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Recent Activity")
                        .font(FontId::new(14.5, font_bold()))
                        .color(p.text_primary),
                );
                if snap.history_scanning {
                    pill_badge(ui, p, "Syncing…", p.warning);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if small_pill_button(ui, p, "View All", None, None).clicked() {
                        self.tab = Tab::Activity;
                    }
                });
            });
            ui.add_space(10.0);

            if merged.is_empty() {
                inset_well(ui, p, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("No transactions yet")
                                .font(FontId::new(13.0, font_semibold()))
                                .color(p.text_secondary),
                        );
                        ui.label(
                            RichText::new(
                                "Receive XSL or mine a block to see wallet activity here.",
                            )
                            .font(FontId::new(11.5, FontFamily::Proportional))
                            .color(p.text_muted),
                        );
                        ui.add_space(10.0);
                    });
                });
            } else {
                let mut open_txid: Option<String> = None;
                let mut open_url: Option<String> = None;
                ui.spacing_mut().item_spacing.y = 4.0;
                for row in merged.iter().take(5) {
                    let (icon, kind_col) = history_kind_style(row.kind, p);
                    let mut ext_clicked = false;
                    let tx_url = explorer::tx_url(&row.txid_hex);
                    let tx_tip = explorer::explorer_tooltip("transaction", &tx_url, self.network);
                    let row_frame = egui::Frame::new()
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(8, 6));
                    let resp = row_frame
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                tx_direction_icon(ui, p, icon, kind_col);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.label(
                                            RichText::new(row.kind.label())
                                                .font(FontId::new(13.0, font_semibold()))
                                                .color(p.text_primary),
                                        );
                                        if !row.confirmed {
                                            status_pill(
                                                ui,
                                                p,
                                                if row.in_mempool {
                                                    "Mempool · 0 conf"
                                                } else {
                                                    "Unconfirmed"
                                                },
                                                p.warning,
                                                true,
                                            );
                                        } else {
                                            let status_str = match row.height {
                                                Some(h) => format!("#{h}"),
                                                None => "Confirmed".to_string(),
                                            };
                                            ui.label(
                                                RichText::new(status_str)
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .color(p.text_muted),
                                            );
                                        }
                                    });
                                    ui.label(
                                        RichText::new(short(&row.txid_hex, 8))
                                            .font(FontId::new(11.0, FontFamily::Monospace))
                                            .color(p.text_muted),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if icon_button(ui, p, Icon::ExternalLink, 22.0, &tx_tip)
                                        .clicked()
                                    {
                                        ext_clicked = true;
                                        open_url = Some(tx_url.clone());
                                    }
                                    let (sign, amt_col) = if row.net_amount > 0 {
                                        (Some('+'), p.success)
                                    } else if row.net_amount < 0 {
                                        (Some('-'), p.danger)
                                    } else {
                                        (None, p.text_secondary)
                                    };
                                    tabular_xsl_label(
                                        ui,
                                        p,
                                        row.net_amount.unsigned_abs(),
                                        sign,
                                        amt_col,
                                        12.5,
                                    );
                                });
                            });
                        })
                        .response;

                    let click = ui.interact(
                        resp.rect,
                        ui.scope_id().with(("ov_tx", &row.txid_hex)),
                        Sense::click(),
                    );
                    if click.hovered() {
                        ui.painter().rect_stroke(
                            resp.rect,
                            CornerRadius::same(8),
                            Stroke::new(1.0, p.border_default),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if !ext_clicked
                        && click
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text("Open transaction in Activity inspector")
                            .clicked()
                    {
                        open_txid = Some(row.txid_hex.clone());
                    }
                }
                if let Some(url) = open_url {
                    self.open_explorer_url(&url);
                } else if let Some(txid) = open_txid {
                    self.view.selected_txid = Some(txid);
                    self.tab = Tab::Activity;
                }
            }
        });
    }

    fn render_overview_node_summary(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Embedded Node")
                        .font(FontId::new(14.5, font_bold()))
                        .color(p.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if small_pill_button(ui, p, "Open Network ->", Some(Icon::Node), None).clicked()
                    {
                        self.node_sub_view = NodeSubView::Peers;
                        self.tab = Tab::Node;
                    }
                });
            });
            ui.add_space(10.0);

            let rows = [
                (
                    "Chain Height",
                    format!("{} (headers {})", snap.height, snap.header_height),
                ),
                ("Tip Hash", short(&snap.tip_hash, 10)),
                (
                    "Mempool",
                    format!(
                        "{} txs ({:.1} KB)",
                        snap.mempool_len,
                        snap.mempool_bytes as f64 / 1024.0
                    ),
                ),
                (
                    "Peers",
                    format!(
                        "{} active / {} known",
                        snap.peer_infos.len(),
                        snap.known_peers.len()
                    ),
                ),
                ("UTXO Set", format!("{} outputs", snap.utxo_count)),
                ("Next Target", format!("0x{:08x}", snap.target_bits)),
                (
                    "Block Reward",
                    format!("{} / block", fmt_xsl_sym(BLOCK_REWARD)),
                ),
                (
                    "Fee Presets",
                    format!(
                        "{} · {} · {} gr/B",
                        snap.fee_presets.min, snap.fee_presets.normal, snap.fee_presets.priority
                    ),
                ),
            ];

            let mut open_url: Option<String> = None;
            inset_well(ui, p, |ui| {
                ui.spacing_mut().item_spacing.y = 7.0;
                for (i, (k, v)) in rows.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(*k)
                                .font(FontId::new(12.0, FontFamily::Proportional))
                                .color(p.text_muted),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if i == 0 {
                                let url = explorer::block_height_url(snap.height);
                                let tip = explorer::explorer_tooltip(
                                    &format!("block #{}", snap.height),
                                    &url,
                                    self.network,
                                );
                                if explorer_link(
                                    ui,
                                    p,
                                    v,
                                    FontId::new(12.0, FontFamily::Monospace),
                                    p.text_primary,
                                    &tip,
                                )
                                .clicked()
                                {
                                    open_url = Some(url);
                                }
                            } else if i == 1 && !snap.tip_hash.is_empty() {
                                let url = explorer::block_hash_url(&snap.tip_hash);
                                let tip =
                                    explorer::explorer_tooltip("tip block", &url, self.network);
                                if explorer_link(
                                    ui,
                                    p,
                                    v,
                                    FontId::new(12.0, FontFamily::Monospace),
                                    p.text_primary,
                                    &tip,
                                )
                                .clicked()
                                {
                                    open_url = Some(url);
                                }
                            } else {
                                scruple_label(
                                    ui,
                                    p,
                                    v,
                                    FontId::new(12.0, FontFamily::Monospace),
                                    p.text_primary,
                                );
                            }
                        });
                    });
                    if i + 1 < rows.len() {
                        hairline(ui, p);
                    }
                }
            });
            if let Some(url) = open_url {
                self.open_explorer_url(&url);
            }
        });
    }

    // ------------------------------------------------------------ tab: activity

    pub(crate) fn tab_activity(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        let activity_wallet = {
            let guard = self.active_wallet.lock().unwrap();
            guard
                .as_ref()
                .map(|aw| (aw.wallet.tx_history.clone(), aw.wallet.labels.clone()))
        };
        let Some((local_hist, labels)) = activity_wallet else {
            self.render_wallet_required_empty(
                ui,
                p,
                "Open a wallet to inspect transaction activity.",
            );
            return;
        };
        let merged = merge_history_rows(&snap.chain_history, &local_hist);
        let maturity = NetworkParams::for_network(self.network).coinbase_maturity;

        // Toolbar
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
            search_input(
                ui,
                p,
                &mut self.view.hist_query,
                "Filter by txid or address…",
                240.0,
            );
            segmented_control(
                ui,
                p,
                &mut self.view.hist_dir,
                &[
                    (0, "All"),
                    (1, "Received"),
                    (2, "Sent"),
                    (3, "Mined"),
                    (4, "Self"),
                ],
            );
            pill_badge(ui, p, &format!("{} txs", merged.len()), p.text_secondary);
            if snap.history_scanning {
                status_pill(ui, p, "Syncing history…", p.warning, true);
            }
        });

        ui.add_space(12.0);

        if merged.is_empty() {
            self.view.selected_txid = None;
            card(ui, p, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(22.0);
                    ui.label(
                        RichText::new("No transactions found for this wallet")
                            .font(FontId::new(14.5, font_semibold()))
                            .color(p.text_secondary),
                    );
                    ui.label(
                        RichText::new("Incoming receives, outgoing spends, and mined blocks appear here automatically.")
                            .font(FontId::new(12.5, FontFamily::Proportional))
                            .color(p.text_muted),
                    );
                    ui.add_space(22.0);
                });
            });
            return;
        }

        let query = self.view.hist_query.trim().to_lowercase();
        let dir_filter = self.view.hist_dir;
        let rows: Vec<ChainTxHistoryRow> = merged
            .iter()
            .filter(|row| {
                let dir_ok = match dir_filter {
                    1 => row.kind == HistoryKind::Received,
                    2 => row.kind == HistoryKind::Sent,
                    3 => row.kind == HistoryKind::Mined,
                    4 => row.kind == HistoryKind::SelfTransfer,
                    _ => true,
                };
                let q_ok = query.is_empty()
                    || row.txid_hex.to_lowercase().contains(&query)
                    || row.counterparty.to_lowercase().contains(&query)
                    || row
                        .wallet_outputs
                        .iter()
                        .chain(row.external_outputs.iter())
                        .any(|o| o.addr_hash.to_lowercase().contains(&query));
                dir_ok && q_ok
            })
            .cloned()
            .collect();

        if rows.is_empty() {
            card(ui, p, |ui| {
                ui.label(
                    RichText::new("No transactions match the current filter.")
                        .color(p.text_secondary),
                );
            });
            return;
        }

        let selected_row = self
            .view
            .selected_txid
            .as_ref()
            .and_then(|txid| merged.iter().find(|r| &r.txid_hex == txid).cloned());
        if self.view.selected_txid.is_some() && selected_row.is_none() {
            self.view.selected_txid = None;
        }

        let mut next_selected: Option<Option<String>> = None;

        master_detail_split(
            ui,
            self,
            selected_row.is_some(),
            340.0,
            |app, ui| {
                compact_card(ui, p, |ui| {
                    let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(460.0);
                    let (tracks, total_w) = resolve_tracks(
                        inner_w,
                        LEDGER_COL_GAP,
                        &[
                            (ColSpec::Flex(1.0, 200.0), Align::LEFT),
                            (ColSpec::Fixed(132.0), Align::LEFT),
                            (ColSpec::Fixed(190.0), Align::RIGHT),
                        ],
                    );

                    egui::ScrollArea::both()
                        .id_salt("activity_scroll")
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            render_locked_header(
                                ui,
                                p,
                                &tracks,
                                &["Transaction", "Confirmation", "Net Amount"],
                                total_w,
                            );

                            for row in &rows {
                                let is_sel = app.view.selected_txid.as_deref()
                                    == Some(row.txid_hex.as_str());
                                let (icon, kind_col) = history_kind_style(row.kind, p);
                                let (sign, amt_col) = if row.net_amount > 0 {
                                    (Some('+'), p.success)
                                } else if row.net_amount < 0 {
                                    (Some('-'), p.danger)
                                } else {
                                    (None, p.text_secondary)
                                };

                                let resp = render_locked_row(
                                    ui,
                                    p,
                                    54.0,
                                    total_w,
                                    is_sel,
                                    true,
                                    &tracks,
                                    |col_idx, ui, _cell_rect| match col_idx {
                                        0 => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 7.0;
                                                tx_direction_icon(ui, p, icon, kind_col);
                                                ui.label(
                                                    RichText::new(row.kind.label())
                                                        .font(FontId::new(13.0, font_semibold()))
                                                        .color(p.text_primary),
                                                );
                                                ui.label(
                                                    RichText::new(short(&row.txid_hex, 8))
                                                        .font(FontId::new(
                                                            11.5,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(p.text_muted),
                                                );
                                            });
                                            let sub = if row.fee > 0 && !row.coinbase {
                                                format!(
                                                    "{} · fee {} gr",
                                                    fmt_time(row.timestamp),
                                                    fmt_grains(row.fee)
                                                )
                                            } else {
                                                fmt_time(row.timestamp)
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(sub)
                                                        .font(FontId::new(
                                                            11.0,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(p.text_muted),
                                                )
                                                .truncate(),
                                            );
                                        }
                                        1 => {
                                            ui.spacing_mut().item_spacing.y = 3.0;
                                            if !row.confirmed {
                                                status_pill(
                                                    ui,
                                                    p,
                                                    if row.in_mempool {
                                                        "Mempool"
                                                    } else {
                                                        "Unconfirmed"
                                                    },
                                                    p.warning,
                                                    true,
                                                );
                                                ui.label(
                                                    RichText::new("0 conf · pending")
                                                        .font(FontId::new(
                                                            10.5,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(p.text_muted),
                                                );
                                            } else if row.coinbase && row.confirmations < maturity {
                                                pill_badge(
                                                    ui,
                                                    p,
                                                    &format!(
                                                        "Maturing {}/{}",
                                                        row.confirmations, maturity
                                                    ),
                                                    p.warning,
                                                );
                                                ui.label(
                                                    RichText::new(
                                                        row.height
                                                            .map(|h| format!("#{h}"))
                                                            .unwrap_or_else(|| "Pruned".into()),
                                                    )
                                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                                    .color(p.text_muted),
                                                );
                                            } else {
                                                let blk_lbl = row
                                                    .height
                                                    .map(|h| format!("#{h}"))
                                                    .unwrap_or_else(|| "Pruned".into());
                                                ui.label(
                                                    RichText::new(blk_lbl)
                                                        .font(FontId::new(
                                                            12.5,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(p.text_primary),
                                                );
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} conf",
                                                        row.confirmations
                                                    ))
                                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                                    .color(p.text_muted),
                                                );
                                            }
                                        }
                                        _ => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            tabular_xsl_label(
                                                ui,
                                                p,
                                                row.net_amount.unsigned_abs(),
                                                sign,
                                                amt_col,
                                                12.5,
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} gr",
                                                    fmt_grains(row.net_amount.unsigned_abs())
                                                ))
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .color(p.text_muted),
                                            );
                                        }
                                    },
                                );

                                if resp.clicked() {
                                    next_selected = Some(if is_sel {
                                        None
                                    } else {
                                        Some(row.txid_hex.clone())
                                    });
                                }
                            }
                        });
                });
            },
            |app, ui| {
                if let Some(ref entry) = selected_row {
                    egui::ScrollArea::vertical()
                        .id_salt("activity_inspector_scroll")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if app.render_tx_inspector(ui, entry, &labels, maturity, p) {
                                app.view.selected_txid = None;
                            }
                        });
                }
            },
        );

        if let Some(sel) = next_selected {
            self.view.selected_txid = sel;
        }
    }

    // ------------------------------------------------------------ tab: addresses

    pub(crate) fn tab_addresses(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        let keys_snapshot = {
            let guard = self.active_wallet.lock().unwrap();
            guard.as_ref().map(|aw| {
                let recv = aw.wallet.keys.iter().filter(|k| !k.is_change()).count();
                let chg = aw.wallet.keys.len() - recv;
                (aw.wallet.keys.clone(), aw.wallet.labels.clone(), recv, chg)
            })
        };
        let Some((keys, labels, recv_count, chg_count)) = keys_snapshot else {
            self.render_wallet_required_empty(
                ui,
                p,
                "Open a wallet to browse and label HD addresses.",
            );
            return;
        };

        let mut addr_stats: HashMap<Hash32, (u64, usize)> = HashMap::new();
        for s in &snap.utxos {
            let e = addr_stats.entry(s.utxo.output.addr_hash).or_insert((0, 0));
            e.0 = e.0.saturating_add(s.utxo.output.amount);
            e.1 += 1;
        }

        let mut derive_requested = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
            search_input(
                ui,
                p,
                &mut self.view.addr_query,
                "Filter address or label…",
                210.0,
            );
            segmented_control(
                ui,
                p,
                &mut self.view.addr_filter,
                &[
                    (AddrFilter::All, "All"),
                    (AddrFilter::Receive, "Receive"),
                    (AddrFilter::Change, "Change"),
                ],
            );
            ui.checkbox(&mut self.view.addr_unused_only, "Unused only");
            pill_badge(
                ui,
                p,
                &format!("{recv_count} recv · {chg_count} chg"),
                p.text_secondary,
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if action_button(
                    ui,
                    p,
                    "Next Receive Address",
                    Some(Icon::Plus),
                    ButtonTone::Primary,
                    true,
                    false,
                )
                .clicked()
                {
                    derive_requested = true;
                }
            });
        });

        ui.add_space(12.0);

        let query = self.view.addr_query.trim().to_lowercase();
        let filter = self.view.addr_filter;
        let unused_only = self.view.addr_unused_only;

        let rows: Vec<(Option<u32>, bool, String, u64, usize, bool)> = keys
            .iter()
            .filter_map(|k| {
                let is_chg = k.is_change();
                match filter {
                    AddrFilter::Receive if is_chg => return None,
                    AddrFilter::Change if !is_chg => return None,
                    _ => {}
                }
                let h = k.addr_hash_or_zero();
                let (bal, count) = addr_stats.get(&h).copied().unwrap_or((0, 0));
                let used = count > 0 || snap.used_addr_hashes.contains(&h);
                if unused_only && used {
                    return None;
                }
                if !query.is_empty() {
                    let lbl = labels.get(&k.address).map(String::as_str).unwrap_or("");
                    if !k.address.to_lowercase().contains(&query)
                        && !lbl.to_lowercase().contains(&query)
                    {
                        return None;
                    }
                }
                Some((k.index, is_chg, k.address.clone(), bal, count, used))
            })
            .collect();

        let selected_addr_row = self
            .view
            .selected_address
            .as_ref()
            .and_then(|sel| rows.iter().find(|r| &r.2 == sel).cloned());
        if self.view.selected_address.is_some() && selected_addr_row.is_none() {
            self.view.selected_address = None;
        }

        let mut copied: Option<String> = None;
        let mut next_selected: Option<Option<String>> = None;

        master_detail_split(
            ui,
            self,
            selected_addr_row.is_some(),
            340.0,
            |app, ui| {
                compact_card(ui, p, |ui| {
                    let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(460.0);
                    let (tracks, total_w) = resolve_tracks(
                        inner_w,
                        LEDGER_COL_GAP,
                        &[
                            (ColSpec::Fixed(68.0), Align::LEFT),
                            (ColSpec::Flex(1.0, 190.0), Align::LEFT),
                            (ColSpec::Fixed(88.0), Align::LEFT),
                            (ColSpec::Fixed(186.0), Align::RIGHT),
                        ],
                    );

                    egui::ScrollArea::both()
                        .id_salt("addresses_scroll")
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            render_locked_header(
                                ui,
                                p,
                                &tracks,
                                &["Path", "Label & Address", "State", "Balance"],
                                total_w,
                            );

                            for (idx, is_chg, address, bal, count, used) in &rows {
                                let is_sel =
                                    app.view.selected_address.as_deref() == Some(address.as_str());
                                let is_copied = app.was_just_copied(address);
                                let mut row_btn_clicked = false;
                                let lbl = labels.get(address).map(String::as_str).unwrap_or("");
                                let idx_str = idx
                                    .map(|i| format!("#{i}"))
                                    .unwrap_or_else(|| "legacy".into());

                                let resp = render_locked_row(
                                    ui,
                                    p,
                                    52.0,
                                    total_w,
                                    is_sel,
                                    true,
                                    &tracks,
                                    |col_idx, ui, cell_rect| match col_idx {
                                        0 => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            ui.label(
                                                RichText::new(idx_str.as_str())
                                                    .font(FontId::new(12.5, FontFamily::Monospace))
                                                    .color(p.text_primary),
                                            );
                                            ui.label(
                                                RichText::new(if *is_chg {
                                                    "Change"
                                                } else {
                                                    "Receive"
                                                })
                                                .font(FontId::new(10.5, font_semibold()))
                                                .color(if *is_chg {
                                                    p.warning
                                                } else {
                                                    p.text_muted
                                                }),
                                            );
                                        }
                                        1 => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            let title = if lbl.is_empty() {
                                                if *is_chg {
                                                    "Internal change address"
                                                } else {
                                                    "Receiving address"
                                                }
                                            } else {
                                                lbl
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(title)
                                                        .font(FontId::new(12.5, font_semibold()))
                                                        .color(if lbl.is_empty() {
                                                            p.text_muted
                                                        } else {
                                                            p.text_primary
                                                        }),
                                                )
                                                .truncate(),
                                            );
                                            let shown_addr = fit_str_middle(
                                                address,
                                                (cell_rect.width() - 8.0).max(90.0),
                                                7.0,
                                                8,
                                            );
                                            ui.label(
                                                RichText::new(shown_addr)
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .color(p.text_secondary),
                                            );
                                        }
                                        2 => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            if !*used {
                                                pill_badge(ui, p, "Fresh", p.accent);
                                            } else {
                                                ui.label(
                                                    RichText::new("Used")
                                                        .font(FontId::new(
                                                            11.5,
                                                            FontFamily::Proportional,
                                                        ))
                                                        .color(p.text_muted),
                                                );
                                            }
                                            if *count > 0 {
                                                ui.label(
                                                    RichText::new(format!("{count} UTXO(s)"))
                                                        .font(FontId::new(
                                                            10.5,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(p.text_muted),
                                                );
                                            }
                                        }
                                        _ => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            let bal_col = if *bal > 0 {
                                                p.success
                                            } else {
                                                p.text_muted
                                            };
                                            tabular_xsl_label(ui, p, *bal, None, bal_col, 12.5);
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                if icon_button(
                                                    ui,
                                                    p,
                                                    if is_copied {
                                                        Icon::Check
                                                    } else {
                                                        Icon::Copy
                                                    },
                                                    20.0,
                                                    if is_copied {
                                                        "Copied!"
                                                    } else {
                                                        "Copy address"
                                                    },
                                                )
                                                .clicked()
                                                {
                                                    row_btn_clicked = true;
                                                    copied = Some(address.clone());
                                                }
                                            });
                                        }
                                    },
                                );

                                if !row_btn_clicked && resp.clicked() {
                                    next_selected = Some(if is_sel {
                                        None
                                    } else {
                                        Some(address.clone())
                                    });
                                }
                            }
                        });
                });
            },
            |app, ui| {
                if let Some((idx, is_chg, ref address, bal, count, used)) = selected_addr_row {
                    egui::ScrollArea::vertical()
                        .id_salt("addr_inspector_scroll")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let (close_req, lbl_changed) = app.render_address_inspector(
                                ui, idx, is_chg, address, bal, count, used, p,
                            );
                            if close_req {
                                app.view.selected_address = None;
                            }
                            if lbl_changed {
                                app.save_active_wallet();
                                app.set_ok("Saved address label.");
                            }
                        });
                }
            },
        );

        if let Some(sel) = next_selected {
            self.view.selected_address = sel;
        }
        if derive_requested {
            self.derive_next_receive(&snap.used_addr_hashes);
        }
        if let Some(addr) = copied {
            ui.ctx().copy_text(addr.clone());
            self.mark_copied(&addr);
            self.set_ok(format!("Copied {}", short(&addr, 10)));
        }
    }

    // ------------------------------------------------------------ tab: coins

    pub(crate) fn tab_coins(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        let coins_state = {
            let guard = self.active_wallet.lock().unwrap();
            guard.as_ref().map(|aw| {
                (
                    aw.wallet.pending_spent.clone(),
                    aw.wallet.frozen_outpoints.clone(),
                    aw.wallet.labels.clone(),
                )
            })
        };
        let Some((pending_spent, frozen_set, labels)) = coins_state else {
            self.render_wallet_required_empty(ui, p, "Open a wallet to manage coins (UTXOs).");
            return;
        };

        let maturity = NetworkParams::for_network(self.network).coinbase_maturity;
        let next_height = snap.height.saturating_add(1);

        let live_selectable: HashSet<scruple::types::OutPoint> = snap
            .utxos
            .iter()
            .filter(|s| !frozen_set.contains(&s.outpoint))
            .map(|s| s.outpoint)
            .collect();
        self.view.selected_coins = self
            .view
            .selected_coins
            .intersection(&live_selectable)
            .copied()
            .collect();

        let selected_total: u64 = snap
            .utxos
            .iter()
            .filter(|s| {
                self.view.selected_coins.contains(&s.outpoint) && !frozen_set.contains(&s.outpoint)
            })
            .map(|s| s.utxo.output.amount)
            .sum();
        let selected_count = self.view.selected_coins.len();

        let mut jump_to_send = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            if action_button(
                ui,
                p,
                "Select Spendable",
                Some(Icon::Check),
                ButtonTone::Secondary,
                true,
                false,
            )
            .clicked()
            {
                self.view.selected_coins = snap
                    .utxos
                    .iter()
                    .filter(|s| {
                        s.mature
                            && !pending_spent.contains(&s.outpoint)
                            && !frozen_set.contains(&s.outpoint)
                    })
                    .map(|s| s.outpoint)
                    .collect();
            }
            if action_button(
                ui,
                p,
                "Clear",
                None,
                ButtonTone::Subtle,
                selected_count > 0,
                false,
            )
            .clicked()
            {
                self.view.selected_coins.clear();
            }

            pill_badge(
                ui,
                p,
                &format!(
                    "{selected_count} selected · {}",
                    fmt_xsl_sym(selected_total)
                ),
                if selected_count > 0 {
                    p.success
                } else {
                    p.text_muted
                },
            );
            if snap.frozen_count > 0 {
                pill_badge(
                    ui,
                    p,
                    &format!(
                        "{} frozen · {}",
                        snap.frozen_count,
                        fmt_xsl_sym(snap.frozen_balance)
                    ),
                    p.cyan,
                );
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if action_button(
                    ui,
                    p,
                    "Send Selected",
                    Some(Icon::Send),
                    ButtonTone::Primary,
                    selected_count > 0,
                    false,
                )
                .on_hover_text("Open Send tab in Coin Control mode spending ONLY checked UTXOs")
                .clicked()
                {
                    self.view.use_selected_coins = true;
                    jump_to_send = true;
                }
            });
        });

        ui.add_space(12.0);

        if snap.utxos.is_empty() {
            self.view.selected_coin = None;
            card(ui, p, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(22.0);
                    ui.label(
                        RichText::new("No live coins owned by this wallet")
                            .font(FontId::new(14.5, font_semibold()))
                            .color(p.text_secondary),
                    );
                    ui.label(
                        RichText::new(
                            "Receive funds or solo mine a block to create spendable UTXOs.",
                        )
                        .font(FontId::new(12.5, FontFamily::Proportional))
                        .color(p.text_muted),
                    );
                    ui.add_space(22.0);
                });
            });
            if jump_to_send {
                self.tab = Tab::Send;
            }
            return;
        }

        let mut sorted: Vec<SpendableUtxo> = snap.utxos.clone();
        sorted.sort_by(|a, b| {
            b.outpoint
                .height
                .cmp(&a.outpoint.height)
                .then(b.outpoint.tx_index.cmp(&a.outpoint.tx_index))
                .then(a.outpoint.out_index.cmp(&b.outpoint.out_index))
        });

        let selected_coin = self
            .view
            .selected_coin
            .and_then(|op| sorted.iter().find(|s| s.outpoint == op).cloned());
        if self.view.selected_coin.is_some() && selected_coin.is_none() {
            self.view.selected_coin = None;
        }

        let mut next_selected: Option<Option<scruple::types::OutPoint>> = None;
        let mut wallet_mutated = false;
        let mut status_msg: Option<String> = None;

        master_detail_split(
            ui,
            self,
            selected_coin.is_some(),
            340.0,
            |app, ui| {
                compact_card(ui, p, |ui| {
                    let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(480.0);
                    let (tracks, total_w) = resolve_tracks(
                        inner_w,
                        LEDGER_COL_GAP,
                        &[
                            (ColSpec::Fixed(28.0), Align::LEFT),
                            (ColSpec::Flex(1.0, 200.0), Align::LEFT),
                            (ColSpec::Fixed(108.0), Align::LEFT),
                            (ColSpec::Fixed(182.0), Align::RIGHT),
                        ],
                    );

                    egui::ScrollArea::both()
                        .id_salt("coins_scroll")
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            render_locked_header(
                                ui,
                                p,
                                &tracks,
                                &["", "Coin & Address", "State", "Amount"],
                                total_w,
                            );

                            for s in &sorted {
                                let op = s.outpoint;
                                let key = outpoint_key(&op);
                                let frozen = frozen_set.contains(&op);
                                let pending = pending_spent.contains(&op);
                                let selectable = s.mature && !pending && !frozen;
                                let mut checked = !frozen && app.view.selected_coins.contains(&op);
                                let is_sel = app.view.selected_coin == Some(op);
                                let confs = next_height.saturating_sub(op.height);
                                let lbl = labels.get(&key).map(String::as_str).unwrap_or("");
                                let addr_str = format_address(
                                    s.utxo.output.addr_version,
                                    &s.utxo.output.addr_hash,
                                );
                                let amt_col = if frozen {
                                    p.cyan
                                } else if !s.mature {
                                    p.warning
                                } else if pending {
                                    p.info
                                } else {
                                    p.success
                                };

                                let mut chk_interacted = false;
                                let resp = render_locked_row(
                                    ui,
                                    p,
                                    54.0,
                                    total_w,
                                    is_sel,
                                    true,
                                    &tracks,
                                    |col_idx, ui, cell_rect| match col_idx {
                                        0 => {
                                            ui.add_space(4.0);
                                            let chk_resp = ui
                                                .add_enabled(
                                                    selectable,
                                                    egui::Checkbox::without_text(&mut checked),
                                                )
                                                .on_hover_text(if frozen {
                                                    "Unfreeze this UTXO before spending"
                                                } else if !s.mature {
                                                    "Coinbase UTXO is not yet mature"
                                                } else if pending {
                                                    "UTXO is spent by a pending transaction"
                                                } else {
                                                    "Include in coin control selection"
                                                });
                                            if chk_resp.changed() {
                                                chk_interacted = true;
                                                if checked {
                                                    app.view.selected_coins.insert(op);
                                                } else {
                                                    app.view.selected_coins.remove(&op);
                                                }
                                            }
                                            if chk_resp.clicked() || chk_resp.hovered() {
                                                chk_interacted |= chk_resp.clicked();
                                            }
                                        }
                                        1 => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            let title = if !lbl.is_empty() {
                                                lbl.to_string()
                                            } else if s.utxo.is_coinbase {
                                                format!("Coinbase {key}")
                                            } else {
                                                format!("UTXO {key}")
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(title)
                                                        .font(FontId::new(12.5, font_semibold()))
                                                        .color(if frozen {
                                                            p.text_muted
                                                        } else {
                                                            p.text_primary
                                                        }),
                                                )
                                                .truncate(),
                                            );
                                            let shown_addr = fit_str_middle(
                                                &addr_str,
                                                (cell_rect.width() - 78.0).max(80.0),
                                                6.8,
                                                7,
                                            );
                                            ui.label(
                                                RichText::new(format!("{key} · {shown_addr}"))
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .color(p.text_muted),
                                            );
                                        }
                                        2 => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            if frozen {
                                                pill_badge(ui, p, "Frozen", p.cyan);
                                            } else if !s.mature {
                                                pill_badge(
                                                    ui,
                                                    p,
                                                    &format!("Maturing {confs}/{maturity}"),
                                                    p.warning,
                                                );
                                            } else if pending {
                                                pill_badge(ui, p, "Pending", p.info);
                                            } else {
                                                ui.label(
                                                    RichText::new(if s.utxo.is_coinbase {
                                                        "Coinbase"
                                                    } else {
                                                        "Ready"
                                                    })
                                                    .font(FontId::new(
                                                        11.5,
                                                        FontFamily::Proportional,
                                                    ))
                                                    .color(p.text_secondary),
                                                );
                                            }
                                            ui.label(
                                                RichText::new(format!("{confs} conf"))
                                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                                    .color(p.text_muted),
                                            );
                                        }
                                        _ => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            tabular_xsl_label(
                                                ui,
                                                p,
                                                s.utxo.output.amount,
                                                None,
                                                amt_col,
                                                12.5,
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} gr",
                                                    fmt_grains(s.utxo.output.amount)
                                                ))
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .color(p.text_muted),
                                            );
                                        }
                                    },
                                );

                                if !chk_interacted && resp.clicked() {
                                    next_selected = Some(if is_sel { None } else { Some(op) });
                                }
                            }
                        });
                });
            },
            |app, ui| {
                if let Some(ref s) = selected_coin {
                    let op = s.outpoint;
                    let frozen = frozen_set.contains(&op);
                    let pending = pending_spent.contains(&op);
                    egui::ScrollArea::vertical()
                        .id_salt("coin_inspector_scroll")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            match app.render_coin_inspector(
                                ui,
                                s,
                                frozen,
                                pending,
                                maturity,
                                next_height,
                                p,
                            ) {
                                CoinInspectorAction::None => {}
                                CoinInspectorAction::Close => {
                                    app.view.selected_coin = None;
                                }
                                CoinInspectorAction::MutatedWallet {
                                    msg,
                                    jump_to_send: jts,
                                } => {
                                    wallet_mutated = true;
                                    status_msg = Some(msg);
                                    if jts {
                                        jump_to_send = true;
                                    }
                                }
                            }
                        });
                }
            },
        );

        if let Some(sel) = next_selected {
            self.view.selected_coin = sel;
        }
        if wallet_mutated {
            self.save_active_wallet();
            self.mark_wallet_dirty();
            if let Some(msg) = status_msg {
                self.set_ok(msg);
            }
        }
        if jump_to_send {
            self.tab = Tab::Send;
        }
    }

    // ------------------------------------------------------------ tab: send

    pub(crate) fn tab_send(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        if !self.is_wallet_open() {
            self.render_wallet_required_empty(
                ui,
                p,
                "Open a wallet to construct and broadcast transactions.",
            );
            return;
        }
        let presets = snap.fee_presets;
        let spendable_unfrozen = snap.wallet_balance.map(|b| b.spendable).unwrap_or(0);
        let parsed_recipient = parse_address(self.view.send_to.trim());

        let (preview_ver, preview_hash) = match &parsed_recipient {
            Ok((v, h)) => (*v, *h),
            Err(_) => (ADDR_VERSION_SQISIGN_L1, [0u8; 32]),
        };

        egui::ScrollArea::vertical()
            .id_salt("send_tab_scroll")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                let two_col = ui.available_width() >= 780.0;
                if two_col {
                    let avail = ui.available_width();
                    let gap = 16.0;
                    let left_w = (avail - gap) * 0.58;
                    let right_w = avail - gap - left_w;

                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        ui.allocate_ui_with_layout(
                            Vec2::new(left_w, 0.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                self.render_send_form(
                                    ui,
                                    snap,
                                    p,
                                    &parsed_recipient,
                                    spendable_unfrozen,
                                    presets,
                                );
                            },
                        );

                        let preview_res = self.build_send_preview(snap, preview_ver, preview_hash);
                        ui.allocate_ui_with_layout(
                            Vec2::new(right_w, 0.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                self.render_send_receipt(ui, p, parsed_recipient, preview_res);
                            },
                        );
                    });
                } else {
                    self.render_send_form(
                        ui,
                        snap,
                        p,
                        &parsed_recipient,
                        spendable_unfrozen,
                        presets,
                    );
                    ui.add_space(14.0);
                    let preview_res = self.build_send_preview(snap, preview_ver, preview_hash);
                    self.render_send_receipt(ui, p, parsed_recipient, preview_res);
                }
                ui.add_space(16.0);
            });
    }

    fn render_send_form(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        p: &Palette,
        parsed_recipient: &Result<(u8, Hash32), String>,
        spendable_unfrozen: u64,
        presets: crate::fees::FeeRatePresets,
    ) {
        card(ui, p, |ui| {
            ui.spacing_mut().item_spacing.y = 14.0;

            // Recipient field
            let mut open_url: Option<String> = None;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.horizontal(|ui| {
                    card_eyebrow(ui, p, "Recipient Address");
                    ui.with_layout(
                        Layout::right_to_left(Align::Center),
                        |ui| match parsed_recipient {
                            Ok((v, _)) => {
                                let trimmed = self.view.send_to.trim();
                                let url = explorer::address_url(trimmed);
                                let tip = explorer::explorer_tooltip(
                                    "recipient address",
                                    &url,
                                    self.network,
                                );
                                if icon_button(ui, p, Icon::ExternalLink, 22.0, &tip).clicked() {
                                    open_url = Some(url);
                                }
                                if *v == ADDR_VERSION_SQISIGN_L1 {
                                    pill_badge(ui, p, "xsl1 · Single-Sig", p.success);
                                } else if *v == ADDR_VERSION_MULTISIG_SQISIGN_L1 {
                                    pill_badge(ui, p, "xsl2 · Multisig Vault", p.info);
                                } else {
                                    pill_badge(ui, p, "Valid Address", p.success);
                                }
                            }
                            Err(_) if !self.view.send_to.trim().is_empty() => {
                                pill_badge(ui, p, "Invalid Address", p.danger);
                            }
                            Err(_) => {}
                        },
                    );
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.view.send_to)
                        .font(FontId::new(13.0, FontFamily::Monospace))
                        .hint_text("xsl1:… or xsl2:…  (Ctrl+V to paste)")
                        .margin(Margin::symmetric(12, 9))
                        .desired_width(f32::INFINITY),
                );
            });
            if let Some(url) = open_url {
                self.open_explorer_url(&url);
            }

            // Amount field
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.horizontal(|ui| {
                    card_eyebrow(ui, p, &format!("Amount ({SYMBOL} {TICKER})"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        scruple_label(
                            ui,
                            p,
                            &format!("Spendable: {}", fmt_xsl_sym(spendable_unfrozen)),
                            FontId::new(11.5, FontFamily::Monospace),
                            p.text_muted,
                        );
                    });
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let field_w = (ui.available_width() - 108.0).max(140.0);
                    let amt_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.view.send_amount)
                            .font(FontId::new(17.0, FontFamily::Monospace))
                            .hint_text(if self.view.send_max {
                                "Sweeping Max (0 change)"
                            } else {
                                "0.00"
                            })
                            .margin(Margin::symmetric(12, 8))
                            .desired_width(field_w),
                    );
                    if amt_resp.changed() && self.view.send_max {
                        self.view.send_max = false;
                    }
                    if action_button(
                        ui,
                        p,
                        if self.view.send_max { "Max ✓" } else { "Send Max" },
                        None,
                        if self.view.send_max {
                            ButtonTone::Primary
                        } else {
                            ButtonTone::Secondary
                        },
                        true,
                        false,
                    )
                    .on_hover_text(
                        "Sweep all selected coins (or all mature unfrozen coins) minus exact fee with zero change",
                    )
                    .clicked()
                    {
                        self.view.send_max = !self.view.send_max;
                        if self.view.send_max {
                            self.view.send_amount.clear();
                        }
                    }
                });
            });

            hairline(ui, p);

            // Fee rate tier cards + slider
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.horizontal(|ui| {
                    card_eyebrow(ui, p, "Network Fee Rate");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mp_note = if presets.mempool_txs > 0 {
                            format!("Live from {} mempool tx(s)", presets.mempool_txs)
                        } else {
                            "Mempool quiet · min relay 1 gr/B".into()
                        };
                        ui.label(
                            RichText::new(mp_note)
                                .font(FontId::new(11.0, FontFamily::Proportional))
                                .color(p.text_muted),
                        );
                    });
                });

                let tiers = [
                    ("Economy", presets.min, "Lowest fee"),
                    ("Normal", presets.normal, "Next blocks"),
                    ("Priority", presets.priority, "Fastest"),
                ];
                let gap = 8.0;
                let tier_w = ((ui.available_width() - gap * 2.0) / 3.0).max(95.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (name, rate, desc) in tiers {
                        let selected = self.view.send_fee_rate == rate;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(tier_w, 56.0), Sense::click());
                        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                        let fill = if selected {
                            p.accent_tint
                        } else if resp.hovered() {
                            p.bg_hover
                        } else {
                            p.bg_inset
                        };
                        let stroke = if selected {
                            Stroke::new(1.5, p.accent)
                        } else {
                            Stroke::new(1.0, p.border_subtle)
                        };
                        ui.painter().rect(
                            rect,
                            CornerRadius::same(9),
                            fill,
                            stroke,
                            egui::StrokeKind::Inside,
                        );
                        ui.painter().text(
                            Pos2::new(rect.min.x + 11.0, rect.min.y + 15.0),
                            egui::Align2::LEFT_CENTER,
                            name,
                            FontId::new(12.0, font_semibold()),
                            if selected { p.accent } else { p.text_primary },
                        );
                        ui.painter().text(
                            Pos2::new(rect.min.x + 11.0, rect.min.y + 33.0),
                            egui::Align2::LEFT_CENTER,
                            format!("{rate} gr/B"),
                            FontId::new(13.0, FontFamily::Monospace),
                            p.text_primary,
                        );
                        ui.painter().text(
                            Pos2::new(rect.max.x - 10.0, rect.min.y + 15.0),
                            egui::Align2::RIGHT_CENTER,
                            desc,
                            FontId::new(10.0, FontFamily::Proportional),
                            p.text_muted,
                        );
                        if resp.clicked() {
                            self.view.send_fee_rate = rate;
                            self.view.send_fee_rate_text = rate.to_string();
                        }
                    }
                });

                ui.horizontal(|ui| {
                    let slider_max = 50u64.max(presets.priority.saturating_mul(2));
                    let mut slider_val = self
                        .view
                        .send_fee_rate
                        .clamp(MIN_RELAY_FEE_PER_BYTE, slider_max);
                    if ui
                        .add(
                            egui::Slider::new(&mut slider_val, MIN_RELAY_FEE_PER_BYTE..=slider_max)
                                .suffix(" gr/B"),
                        )
                        .changed()
                    {
                        self.view.send_fee_rate = slider_val;
                        self.view.send_fee_rate_text = slider_val.to_string();
                    }
                    ui.label(
                        RichText::new("Exact:")
                            .font(FontId::new(11.5, FontFamily::Proportional))
                            .color(p.text_muted),
                    );
                    let exact_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.view.send_fee_rate_text)
                            .font(FontId::new(12.5, FontFamily::Monospace))
                            .desired_width(64.0),
                    );
                    if exact_resp.changed() {
                        if let Ok(v) = self.view.send_fee_rate_text.trim().parse::<u64>() {
                            self.view.send_fee_rate = v.max(MIN_RELAY_FEE_PER_BYTE);
                        }
                    }
                    if exact_resp.lost_focus() {
                        let clamped = self
                            .view
                            .send_fee_rate_text
                            .trim()
                            .parse::<u64>()
                            .unwrap_or(MIN_RELAY_FEE_PER_BYTE)
                            .max(MIN_RELAY_FEE_PER_BYTE);
                        self.view.send_fee_rate = clamped;
                        self.view.send_fee_rate_text = clamped.to_string();
                    }
                });
            });

            hairline(ui, p);

            // Coin control well
            inset_well(ui, p, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(
                        &mut self.view.use_selected_coins,
                        "Coin control: spend only coins checked in Coins tab",
                    );
                    if self.view.use_selected_coins {
                        let sel_sum: u64 = snap
                            .utxos
                            .iter()
                            .filter(|s| self.view.selected_coins.contains(&s.outpoint) && s.mature)
                            .map(|s| s.utxo.output.amount)
                            .sum();
                        pill_badge(
                            ui,
                            p,
                            &format!(
                                "{} coin(s) · {}",
                                self.view.selected_coins.len(),
                                fmt_xsl_sym(sel_sum)
                            ),
                            p.info,
                        );
                    }
                });
            });
        });
    }

    fn render_send_receipt(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        parsed_recipient: Result<(u8, Hash32), String>,
        preview_res: Result<
            (
                Vec<(scruple::types::OutPoint, scruple::types::Utxo)>,
                scruple::wallet::TxBuildPreview,
            ),
            String,
        >,
    ) {
        card(ui, p, |ui| {
            ui.horizontal(|ui| {
                card_eyebrow(ui, p, "Transaction Preview");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    pill_badge(ui, p, "Dandelion++", p.accent);
                });
            });
            ui.add_space(10.0);

            match &preview_res {
                Ok((_chosen, preview)) => {
                    inset_well(ui, p, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        let kv =
                            |ui: &mut Ui, label: &str, value: String, col: Color32, bold: bool| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(label)
                                            .font(FontId::new(12.5, FontFamily::Proportional))
                                            .color(p.text_secondary),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        scruple_label(
                                            ui,
                                            p,
                                            &value,
                                            FontId::new(
                                                if bold { 13.5 } else { 12.5 },
                                                if bold {
                                                    font_bold()
                                                } else {
                                                    FontFamily::Monospace
                                                },
                                            ),
                                            col,
                                        );
                                    });
                                });
                            };

                        kv(
                            ui,
                            "Send Amount",
                            fmt_xsl_sym(preview.send_amount),
                            p.success,
                            true,
                        );
                        hairline(ui, p);
                        kv(
                            ui,
                            "Tx Size",
                            format!(
                                "{} B ({} in → {} out)",
                                preview.exact_bytes, preview.input_count, preview.output_count
                            ),
                            p.text_primary,
                            false,
                        );
                        kv(
                            ui,
                            "Fee Rate",
                            format!("{:.2} gr/B", preview.effective_fee_rate),
                            p.text_primary,
                            false,
                        );
                        kv(
                            ui,
                            "Network Fee",
                            format!(
                                "{} gr ({})",
                                fmt_grains(preview.fee),
                                fmt_xsl_sym(preview.fee)
                            ),
                            p.warning,
                            false,
                        );

                        if preview.change_amount > 0 {
                            kv(
                                ui,
                                "Change (fresh odd HD)",
                                fmt_xsl_sym(preview.change_amount),
                                p.text_secondary,
                                false,
                            );
                        } else if preview.change_absorbed_as_fee > 0 {
                            kv(
                                ui,
                                "Change",
                                format!(
                                    "0 ({} gr dust → fee)",
                                    fmt_grains(preview.change_absorbed_as_fee)
                                ),
                                p.warning,
                                false,
                            );
                        } else {
                            kv(ui, "Change", "0 (exact sweep)".into(), p.success, false);
                        }

                        hairline(ui, p);
                        kv(
                            ui,
                            "Total Debited",
                            fmt_xsl_sym(preview.send_amount.saturating_add(preview.fee)),
                            p.text_primary,
                            true,
                        );
                    });
                }
                Err(e) => {
                    inset_well(ui, p, |ui| {
                        let is_empty_prompt =
                            self.view.send_amount.trim().is_empty() && !self.view.send_max;
                        ui.label(
                            RichText::new(e)
                                .font(FontId::new(12.5, FontFamily::Proportional))
                                .color(if is_empty_prompt {
                                    p.text_muted
                                } else {
                                    p.danger
                                }),
                        );
                    });
                }
            }

            ui.add_space(14.0);
            let can_review = parsed_recipient.is_ok() && preview_res.is_ok();
            if action_button(
                ui,
                p,
                "Review & Sign Transaction",
                Some(Icon::Send),
                ButtonTone::Primary,
                can_review,
                true,
            )
            .clicked()
            {
                if let (Ok((ver, hash)), Ok((chosen, preview))) = (parsed_recipient, preview_res) {
                    self.dialog = Some(Dialog::ConfirmSend {
                        to: self.view.send_to.trim().to_string(),
                        recipient_version: ver,
                        recipient_hash: hash,
                        selected_utxos: chosen,
                        preview,
                        send_max: self.view.send_max,
                        fee_rate: self.view.send_fee_rate.max(MIN_RELAY_FEE_PER_BYTE),
                        coin_control: self.view.use_selected_coins,
                        verified_step: false,
                    });
                }
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new("Opens 2-step confirmation before signing and relaying via Dandelion++ stem phase.")
                    .font(FontId::new(11.5, FontFamily::Proportional))
                    .color(p.text_muted),
            );
        });
    }

    // ------------------------------------------------------------ tab: receive

    pub(crate) fn tab_receive(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        if !self.is_wallet_open() {
            self.render_wallet_required_empty(
                ui,
                p,
                "Open a wallet to generate receiving addresses.",
            );
            return;
        }
        let preview = self.next_unused_receive_preview(snap);
        let mut derive = false;
        let mut copied: Option<String> = None;
        let mut qr_for: Option<String> = None;
        let mut open_url: Option<String> = None;

        let keys_and_labels = {
            let guard = self.active_wallet.lock().unwrap();
            guard
                .as_ref()
                .map(|aw| (aw.wallet.keys.clone(), aw.wallet.labels.clone()))
                .unwrap_or_default()
        };
        let mut addr_stats: HashMap<Hash32, (u64, usize)> = HashMap::new();
        for s in &snap.utxos {
            let e = addr_stats.entry(s.utxo.output.addr_hash).or_insert((0, 0));
            e.0 = e.0.saturating_add(s.utxo.output.amount);
            e.1 += 1;
        }

        egui::ScrollArea::vertical()
            .id_salt("receive_tab_scroll")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;

                // 1. HERO RECEIVE CARD
                card(ui, p, |ui| match &preview {
                    Some((idx, addr, lbl)) => {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 22.0;
                            qr_card(ui, p, addr, 196.0);

                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 10.0;
                                ui.horizontal(|ui| {
                                    card_eyebrow(ui, p, "Next Unused Receive Address");
                                    let idx_str = idx
                                        .map(|i| format!("HD #{i} (even)"))
                                        .unwrap_or_else(|| "Legacy".into());
                                    pill_badge(ui, p, &idx_str, p.accent);
                                });

                                let addr_url = explorer::address_url(addr);
                                let addr_tip =
                                    explorer::explorer_tooltip("address", &addr_url, self.network);
                                inset_well(ui, p, |ui| {
                                    if explorer_link_wrap(
                                        ui,
                                        p,
                                        addr,
                                        FontId::new(14.0, FontFamily::Monospace),
                                        p.text_primary,
                                        &addr_tip,
                                    )
                                    .clicked()
                                    {
                                        open_url = Some(addr_url.clone());
                                    }
                                });

                                if let Some(l) = lbl {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("Label:").color(p.text_muted));
                                        pill_badge(ui, p, l, p.info);
                                    });
                                }

                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let is_copied = self.was_just_copied(addr);
                                    if action_button(
                                        ui,
                                        p,
                                        if is_copied { "Copied to Clipboard" } else { "Copy Address" },
                                        Some(if is_copied { Icon::Check } else { Icon::Copy }),
                                        ButtonTone::Primary,
                                        true,
                                        false,
                                    )
                                    .clicked()
                                    {
                                        copied = Some(addr.clone());
                                    }
                                    if action_button(
                                        ui,
                                        p,
                                        "Derive Fresh Address",
                                        Some(Icon::Plus),
                                        ButtonTone::Secondary,
                                        true,
                                        false,
                                    )
                                    .on_hover_text(
                                        "Derive a fresh even HD receiving address (skips already-used indices)",
                                    )
                                    .clicked()
                                    {
                                        derive = true;
                                    }
                                    if action_button(
                                        ui,
                                        p,
                                        "Explorer",
                                        Some(Icon::ExternalLink),
                                        ButtonTone::Secondary,
                                        true,
                                        false,
                                    )
                                    .on_hover_text(&addr_tip)
                                    .clicked()
                                    {
                                        open_url = Some(addr_url);
                                    }
                                });

                                ui.label(
                                    RichText::new(
                                        "Share this SQIsign-L1 address or QR code to receive XSL. Each payment should use a fresh address for privacy.",
                                    )
                                    .font(FontId::new(12.0, FontFamily::Proportional))
                                    .color(p.text_muted),
                                );
                            });
                        });
                    }
                    None => {
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new("No addresses derived yet.").color(p.text_secondary));
                            ui.add_space(8.0);
                            if action_button(
                                ui,
                                p,
                                "Derive First Address",
                                Some(Icon::Plus),
                                ButtonTone::Primary,
                                true,
                                false,
                            )
                            .clicked()
                            {
                                derive = true;
                            }
                        });
                    }
                });

                // 2. RECENT ADDRESSES CARD
                compact_card(ui, p, |ui| {
                    ui.horizontal(|ui| {
                        card_eyebrow(ui, p, "Recent Addresses");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.checkbox(
                                &mut self.view.recv_show_change,
                                "Show change addresses (odd HD)",
                            );
                        });
                    });
                    ui.add_space(10.0);

                    let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(460.0);
                    let (tracks, total_w) = resolve_tracks(
                        inner_w,
                        LEDGER_COL_GAP,
                        &[
                            (ColSpec::Fixed(72.0), Align::LEFT),
                            (ColSpec::Flex(1.0, 210.0), Align::LEFT),
                            (ColSpec::Fixed(188.0), Align::RIGHT),
                        ],
                    );

                    egui::ScrollArea::horizontal()
                        .id_salt("recv_recent_hscroll")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            render_locked_header(
                                ui,
                                p,
                                &tracks,
                                &["Path", "Label & Address", "Balance & Actions"],
                                total_w,
                            );

                            for k in keys_and_labels
                                .0
                                .iter()
                                .filter(|k| self.view.recv_show_change || !k.is_change())
                                .rev()
                                .take(15)
                            {
                                let (bal, _) = addr_stats
                                    .get(&k.addr_hash_or_zero())
                                    .copied()
                                    .unwrap_or((0, 0));
                                let idx_str = k
                                    .index
                                    .map(|i| format!("#{i}"))
                                    .unwrap_or_else(|| "legacy".into());
                                let is_chg = k.is_change();
                                let lbl_txt = keys_and_labels
                                    .1
                                    .get(&k.address)
                                    .map(String::as_str)
                                    .unwrap_or("");
                                let is_copied = self.was_just_copied(&k.address);
                                let row_url = explorer::address_url(&k.address);
                                let row_tip = explorer::explorer_tooltip(
                                    "address",
                                    &row_url,
                                    self.network,
                                );

                                render_locked_row(
                                    ui,
                                    p,
                                    52.0,
                                    total_w,
                                    false,
                                    false,
                                    &tracks,
                                    |col_idx, ui, cell_rect| match col_idx {
                                        0 => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            ui.label(
                                                RichText::new(idx_str.as_str())
                                                    .font(FontId::new(12.5, FontFamily::Monospace))
                                                    .color(p.text_primary),
                                            );
                                            ui.label(
                                                RichText::new(if is_chg {
                                                    "Change"
                                                } else {
                                                    "Receive"
                                                })
                                                .font(FontId::new(10.5, font_semibold()))
                                                .color(if is_chg {
                                                    p.warning
                                                } else {
                                                    p.text_muted
                                                }),
                                            );
                                        }
                                        1 => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            let title = if lbl_txt.is_empty() {
                                                if is_chg {
                                                    "Internal change address"
                                                } else {
                                                    "Receiving address"
                                                }
                                            } else {
                                                lbl_txt
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(title)
                                                        .font(FontId::new(12.5, font_semibold()))
                                                        .color(if lbl_txt.is_empty() {
                                                            p.text_muted
                                                        } else {
                                                            p.text_primary
                                                        }),
                                                )
                                                .truncate(),
                                            );
                                            let shown_addr = fit_str_middle(
                                                &k.address,
                                                (cell_rect.width() - 18.0).max(95.0),
                                                7.0,
                                                9,
                                            );
                                            if explorer_link(
                                                ui,
                                                p,
                                                &shown_addr,
                                                FontId::new(11.0, FontFamily::Monospace),
                                                p.text_secondary,
                                                &row_tip,
                                            )
                                            .clicked()
                                            {
                                                open_url = Some(row_url.clone());
                                            }
                                        }
                                        _ => {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            tabular_xsl_label(
                                                ui,
                                                p,
                                                bal,
                                                None,
                                                if bal > 0 { p.success } else { p.text_muted },
                                                12.5,
                                            );
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                if icon_button(
                                                    ui,
                                                    p,
                                                    if is_copied {
                                                        Icon::Check
                                                    } else {
                                                        Icon::Copy
                                                    },
                                                    20.0,
                                                    if is_copied {
                                                        "Copied!"
                                                    } else {
                                                        "Copy address"
                                                    },
                                                )
                                                .clicked()
                                                {
                                                    copied = Some(k.address.clone());
                                                }
                                                if icon_button(
                                                    ui,
                                                    p,
                                                    Icon::Qr,
                                                    20.0,
                                                    "Show QR code",
                                                )
                                                .clicked()
                                                {
                                                    qr_for = Some(k.address.clone());
                                                }
                                            });
                                        }
                                    },
                                );
                            }
                        });
                });
                ui.add_space(16.0);
            });

        if let Some(addr) = copied {
            ui.ctx().copy_text(addr.clone());
            self.mark_copied(&addr);
            self.set_ok("Receiving address copied to clipboard.");
        }
        if let Some(addr) = qr_for {
            self.dialog = Some(Dialog::Qr { address: addr });
        }
        if let Some(url) = open_url {
            self.open_explorer_url(&url);
        }
        if derive {
            self.derive_next_receive(&snap.used_addr_hashes);
        }
    }

    // ------------------------------------------------------------ tab: multisig

    pub(crate) fn tab_multisig(&mut self, ui: &mut Ui, p: &Palette) {
        let mut status_update: Option<(bool, String)> = None;
        let mut copy_text_req: Option<String> = None;
        let mut qr_req: Option<String> = None;
        let mut open_url: Option<String> = None;
        let mut jump_send_to: Option<String> = None;
        let mut refresh_vault = false;
        let mut sign_active = false;
        let mut broadcast_final = false;

        let local_keys: Vec<(Option<u32>, bool, String, String)> = {
            let guard = self.active_wallet.lock().unwrap();
            guard
                .as_ref()
                .map(|aw| {
                    aw.wallet
                        .keys
                        .iter()
                        .map(|k| {
                            (
                                k.index,
                                k.is_change(),
                                k.address.clone(),
                                k.pubkey_hex.clone(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let wallet_open = !local_keys.is_empty();

        egui::ScrollArea::vertical()
            .id_salt("multisig_tab_scroll")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;

                // CARD 1: DERIVE VAULT
                card(ui, p, |ui| {
                    ui.horizontal(|ui| {
                        pill_badge(ui, p, "Step 1", p.accent);
                        ui.label(
                            RichText::new("Derive M-of-N Multisig Vault (xsl2:)")
                                .font(FontId::new(15.0, font_bold()))
                                .color(p.text_primary),
                        );
                    });
                    ui.add_space(10.0);

                    if wallet_open {
                        if self.multisig.local_key_idx >= local_keys.len() {
                            self.multisig.local_key_idx = 0;
                        }
                        let sel = &local_keys[self.multisig.local_key_idx];
                        inset_well(ui, p, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                                ui.label(
                                    RichText::new("My cosigner key:")
                                        .font(FontId::new(12.5, font_semibold()))
                                        .color(p.text_secondary),
                                );
                                egui::ComboBox::from_id_salt("ms_local_key_combo")
                                    .selected_text(format!(
                                        "#{} ({})",
                                        sel.0
                                            .map(|i| i.to_string())
                                            .unwrap_or_else(|| "legacy".into()),
                                        short(&sel.2, 6)
                                    ))
                                    .show_ui(ui, |ui| {
                                        for (idx, k) in local_keys.iter().enumerate() {
                                            let lbl = format!(
                                                "#{} ({}) {}",
                                                k.0.map(|i| i.to_string())
                                                    .unwrap_or_else(|| "legacy".into()),
                                                if k.1 { "change" } else { "recv" },
                                                short(&k.2, 6)
                                            );
                                            ui.selectable_value(
                                                &mut self.multisig.local_key_idx,
                                                idx,
                                                lbl,
                                            );
                                        }
                                    });
                                let pk_hex = local_keys[self.multisig.local_key_idx].3.clone();
                                ui.label(
                                    RichText::new(short(&pk_hex, 12))
                                        .font(FontId::new(11.5, FontFamily::Monospace))
                                        .color(p.text_muted),
                                );
                                if small_pill_button(ui, p, "Copy Pubkey", Some(Icon::Copy), None)
                                    .clicked()
                                {
                                    copy_text_req = Some(pk_hex.clone());
                                    status_update =
                                        Some((false, "Copied 83-byte SQIsign pubkey hex.".into()));
                                }
                                if small_pill_button(
                                    ui,
                                    p,
                                    "Add to Vault",
                                    Some(Icon::Plus),
                                    Some(p.accent),
                                )
                                .clicked()
                                {
                                    if self.multisig.append_pubkey_hex(&pk_hex) {
                                        status_update = Some((
                                            false,
                                            "Added active wallet pubkey to vault list.".into(),
                                        ));
                                    } else {
                                        status_update =
                                            Some((false, "Pubkey is already in the list.".into()));
                                    }
                                }
                            });
                        });
                    } else {
                        inset_well(ui, p, |ui| {
                            ui.label(
                                RichText::new(
                                    "Open a wallet in the sidebar to export its pubkey or sign PartialTx bundles.",
                                )
                                .color(p.text_muted),
                            );
                        });
                    }

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Threshold (M):")
                                .font(FontId::new(12.5, font_semibold()))
                                .color(p.text_secondary),
                        );
                        ui.add(
                            egui::DragValue::new(&mut self.multisig.threshold)
                                .range(1..=MAX_MULTISIG_KEYS as u8),
                        );
                        let n_keys = multisig::parse_pubkey_lines(&self.multisig.pubkeys_text).len();
                        ui.label(
                            RichText::new(format!(
                                "of {n_keys} cosigner pubkey(s) · max {MAX_MULTISIG_KEYS}"
                            ))
                            .color(p.text_muted),
                        );
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Cosigner 83-byte SQIsign public keys (one 166-char hex string per line):",
                        )
                        .font(FontId::new(11.5, FontFamily::Proportional))
                        .color(p.text_muted),
                    );
                    ui.add(
                        egui::TextEdit::multiline(&mut self.multisig.pubkeys_text)
                            .desired_width(f32::INFINITY)
                            .desired_rows(4)
                            .font(egui::TextStyle::Monospace)
                            .hint_text(
                                "<166-hex cosigner 1 pubkey>\n<166-hex cosigner 2 pubkey>\n<166-hex cosigner 3 pubkey>",
                            ),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if action_button(
                            ui,
                            p,
                            "Derive xsl2: Vault Address",
                            Some(Icon::Multisig),
                            ButtonTone::Primary,
                            true,
                            false,
                        )
                        .clicked()
                        {
                            match self.multisig.derive_vault() {
                                Ok((desc, addr)) => {
                                    status_update = Some((
                                        false,
                                        format!(
                                            "Derived {}-of-{} vault {}",
                                            desc.threshold,
                                            desc.pubkeys.len(),
                                            short(&addr, 12)
                                        ),
                                    ));
                                }
                                Err(e) => {
                                    status_update =
                                        Some((true, format!("Vault derivation error: {e}")));
                                }
                            }
                        }
                        if let Some(e) = &self.multisig.derive_error {
                            ui.label(RichText::new(e).color(p.danger));
                        }
                    });

                    if let Some(vault_addr) = self.multisig.derived_address.clone() {
                        let vault_url = explorer::address_url(&vault_addr);
                        let vault_tip = explorer::explorer_tooltip(
                            "multisig vault",
                            &vault_url,
                            self.network,
                        );
                        ui.add_space(10.0);
                        inset_well(ui, p, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                pill_badge(ui, p, "xsl2: VAULT", p.info);
                                if explorer_link_wrap(
                                    ui,
                                    p,
                                    &vault_addr,
                                    FontId::new(13.0, FontFamily::Monospace),
                                    p.text_primary,
                                    &vault_tip,
                                )
                                .clicked()
                                {
                                    open_url = Some(vault_url.clone());
                                }
                            });
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if small_pill_button(ui, p, "Copy Vault", Some(Icon::Copy), None)
                                    .clicked()
                                {
                                    copy_text_req = Some(vault_addr.clone());
                                    status_update =
                                        Some((false, "Copied xsl2: vault address.".into()));
                                }
                                if small_pill_button(ui, p, "QR", Some(Icon::Qr), None).clicked() {
                                    qr_req = Some(vault_addr.clone());
                                }
                                if small_pill_button(
                                    ui,
                                    p,
                                    "Explorer",
                                    Some(Icon::ExternalLink),
                                    None,
                                )
                                .on_hover_text(&vault_tip)
                                .clicked()
                                {
                                    open_url = Some(vault_url);
                                }
                                if wallet_open
                                    && small_pill_button(
                                        ui,
                                        p,
                                        "Send to Vault",
                                        Some(Icon::Send),
                                        Some(p.accent),
                                    )
                                    .clicked()
                                {
                                    jump_send_to = Some(vault_addr.clone());
                                }
                                if small_pill_button(
                                    ui,
                                    p,
                                    "Refresh UTXOs",
                                    Some(Icon::Refresh),
                                    None,
                                )
                                .clicked()
                                {
                                    refresh_vault = true;
                                }
                            });

                            if let Some(e) = &self.multisig.vault_error {
                                ui.add_space(4.0);
                                ui.label(RichText::new(e).color(p.danger));
                            }
                            if !self.multisig.vault_utxos.is_empty() {
                                let mature_sum: u64 = self
                                    .multisig
                                    .vault_utxos
                                    .iter()
                                    .filter(|u| u.mature)
                                    .map(|u| u.utxo.output.amount)
                                    .sum();
                                ui.add_space(8.0);
                                hairline(ui, p);
                                ui.add_space(8.0);
                                scruple_label(
                                    ui,
                                    p,
                                    &format!(
                                        "Vault UTXOs: {} ({} mature)",
                                        self.multisig.vault_utxos.len(),
                                        fmt_xsl_sym(mature_sum)
                                    ),
                                    FontId::new(12.5, font_semibold()),
                                    p.success,
                                );
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("Propose to:");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.multisig.propose_to)
                                            .hint_text("xsl1:… or xsl2:…")
                                            .desired_width(240.0),
                                    );
                                    ui.label("Amount:");
                                    ui.add(
                                        egui::TextEdit::singleline(
                                            &mut self.multisig.propose_amount,
                                        )
                                        .hint_text("0.00")
                                        .desired_width(90.0),
                                    );
                                    ui.label("gr/B:");
                                    ui.add(
                                        egui::DragValue::new(&mut self.multisig.propose_fee_rate)
                                            .range(MIN_RELAY_FEE_PER_BYTE..=1000),
                                    );
                                    if small_pill_button(
                                        ui,
                                        p,
                                        "Propose PartialTx",
                                        Some(Icon::Send),
                                        Some(p.accent),
                                    )
                                    .clicked()
                                    {
                                        match parse_scruples(&self.multisig.propose_amount) {
                                            Ok(amt) if amt > 0 => {
                                                let to = self.multisig.propose_to.clone();
                                                let rate = self.multisig.propose_fee_rate;
                                                match self
                                                    .multisig
                                                    .propose_vault_spend(&to, amt, rate)
                                                {
                                                    Ok(fee) => {
                                                        status_update = Some((
                                                            false,
                                                            format!(
                                                                "Proposed PartialTx (fee {} grains); ready for cosigners.",
                                                                fmt_grains(fee)
                                                            ),
                                                        ));
                                                    }
                                                    Err(e) => {
                                                        status_update = Some((
                                                            true,
                                                            format!("Propose failed: {e}"),
                                                        ));
                                                    }
                                                }
                                            }
                                            _ => {
                                                status_update = Some((
                                                    true,
                                                    "Enter a valid XSL amount to propose.".into(),
                                                ));
                                            }
                                        }
                                    }
                                });
                            }
                        });
                    }
                });

                // CARD 2: COSIGN PARTIAL TRANSACTION
                card(ui, p, |ui| {
                    ui.horizontal(|ui| {
                        pill_badge(ui, p, "Step 2", p.info);
                        ui.label(
                            RichText::new("Cosign Partial Transaction (PartialTx JSON)")
                                .font(FontId::new(15.0, font_bold()))
                                .color(p.text_primary),
                        );
                    });
                    ui.add_space(10.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("File:").color(p.text_secondary));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.multisig.partial_file_path)
                                .hint_text("./partial-tx.json")
                                .desired_width(260.0),
                        );
                        if action_button(
                            ui,
                            p,
                            "Load File",
                            Some(Icon::Import),
                            ButtonTone::Secondary,
                            true,
                            false,
                        )
                        .clicked()
                        {
                            let path = PathBuf::from(self.multisig.partial_file_path.trim());
                            match self.multisig.load_partial_file(&path) {
                                Ok(()) => {
                                    status_update = Some((
                                        false,
                                        format!("Loaded PartialTx from {}", path.display()),
                                    ));
                                }
                                Err(e) => {
                                    self.multisig.partial_error = Some(e.clone());
                                    status_update =
                                        Some((true, format!("Load PartialTx failed: {e}")));
                                }
                            }
                        }
                        if action_button(
                            ui,
                            p,
                            "Parse JSON Below",
                            None,
                            ButtonTone::Secondary,
                            true,
                            false,
                        )
                        .clicked()
                        {
                            let raw = self.multisig.partial_json_input.clone();
                            match self.multisig.load_partial_json(&raw) {
                                Ok(()) => {
                                    status_update =
                                        Some((false, "Loaded & validated PartialTx JSON.".into()));
                                }
                                Err(e) => {
                                    self.multisig.partial_error = Some(e.clone());
                                    status_update =
                                        Some((true, format!("Invalid PartialTx: {e}")));
                                }
                            }
                        }
                    });

                    ui.add_space(8.0);
                    ui.add(
                        egui::TextEdit::multiline(&mut self.multisig.partial_json_input)
                            .desired_width(f32::INFINITY)
                            .desired_rows(5)
                            .font(egui::TextStyle::Monospace)
                            .hint_text("Paste PartialTx JSON here or load from file…"),
                    );

                    if let Some(e) = &self.multisig.partial_error {
                        ui.add_space(4.0);
                        ui.label(RichText::new(e).color(p.danger));
                    }

                    if let Some(summary_res) = self.multisig.summary() {
                        ui.add_space(10.0);
                        match summary_res {
                            Ok(sum) => {
                                inset_well(ui, p, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new("TxID:").color(p.text_muted));
                                        let tx_url = explorer::tx_url(&sum.txid_hex);
                                        let tx_tip = explorer::explorer_tooltip(
                                            "transaction",
                                            &tx_url,
                                            self.network,
                                        );
                                        if explorer_link(
                                            ui,
                                            p,
                                            &short(&sum.txid_hex, 12),
                                            FontId::new(12.0, FontFamily::Monospace),
                                            p.text_primary,
                                            &tx_tip,
                                        )
                                        .clicked()
                                        {
                                            open_url = Some(tx_url);
                                        }
                                        ui.label(RichText::new("·").color(p.text_muted));
                                        ui.label(RichText::new("Sighash:").color(p.text_muted));
                                        ui.label(
                                            RichText::new(short(&sum.sighash_hex, 10))
                                                .font(FontId::new(12.0, FontFamily::Monospace))
                                                .color(p.text_secondary),
                                        );
                                    });
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        pill_badge(ui, p, &format!("In {}", fmt_xsl_sym(sum.total_in)), p.text_secondary);
                                        pill_badge(ui, p, &format!("Out {}", fmt_xsl_sym(sum.total_out)), p.success);
                                        pill_badge(
                                            ui,
                                            p,
                                            &format!("Fee {} gr", fmt_grains(sum.fee)),
                                            p.warning,
                                        );
                                    });

                                    if let Some(ptx) = self.multisig.partial_tx.as_ref() {
                                        ui.add_space(8.0);
                                        card_eyebrow(ui, p, "Outputs");
                                        for (i, o) in ptx.outputs.iter().enumerate() {
                                            let a = format_output_addr(o.addr_version, &o.addr_hash);
                                            let out_url = explorer::address_url(&a);
                                            let out_tip = explorer::explorer_tooltip(
                                                "output address",
                                                &out_url,
                                                self.network,
                                            );
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 8.0;
                                                ui.label(
                                                    RichText::new(format!("#{i}"))
                                                        .font(FontId::new(12.0, FontFamily::Monospace))
                                                        .color(p.text_muted),
                                                );
                                                scruple_label(
                                                    ui,
                                                    p,
                                                    &fmt_xsl_sym(o.amount),
                                                    FontId::new(12.0, FontFamily::Monospace),
                                                    p.text_primary,
                                                );
                                                ui.label(RichText::new("→").color(p.text_muted));
                                                if explorer_link(
                                                    ui,
                                                    p,
                                                    &short(&a, 16),
                                                    FontId::new(12.0, FontFamily::Monospace),
                                                    p.text_primary,
                                                    &out_tip,
                                                )
                                                .clicked()
                                                {
                                                    open_url = Some(out_url);
                                                }
                                            });
                                        }
                                    }

                                    ui.add_space(10.0);
                                    card_eyebrow(ui, p, "Signature Progress");
                                    ui.add_space(4.0);
                                    for (addr, valid, needed) in &sum.progress {
                                        let ok = *needed > 0 && *valid >= *needed;
                                        let frac = if *needed == 0 {
                                            0.0
                                        } else {
                                            (*valid as f32 / *needed as f32).clamp(0.0, 1.0)
                                        };
                                        let sig_url = explorer::address_url(addr);
                                        let sig_tip = explorer::explorer_tooltip(
                                            "address",
                                            &sig_url,
                                            self.network,
                                        );
                                        ui.horizontal(|ui| {
                                            pill_badge(
                                                ui,
                                                p,
                                                &format!("{valid} / {needed} sigs"),
                                                if ok { p.success } else { p.warning },
                                            );
                                            if explorer_link(
                                                ui,
                                                p,
                                                &short(addr, 14),
                                                FontId::new(12.0, FontFamily::Monospace),
                                                p.text_secondary,
                                                &sig_tip,
                                            )
                                            .clicked()
                                            {
                                                open_url = Some(sig_url);
                                            }
                                        });
                                        progress_bar(
                                            ui,
                                            p,
                                            frac,
                                            if ok { p.success } else { p.warning },
                                            6.0,
                                        );
                                        ui.add_space(4.0);
                                    }

                                    ui.add_space(10.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        if action_button(
                                            ui,
                                            p,
                                            "Sign with Active Wallet",
                                            Some(Icon::Multisig),
                                            ButtonTone::Secondary,
                                            wallet_open,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            sign_active = true;
                                        }
                                        if action_button(
                                            ui,
                                            p,
                                            "Copy JSON",
                                            Some(Icon::Copy),
                                            ButtonTone::Secondary,
                                            true,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            copy_text_req =
                                                Some(self.multisig.partial_json_input.clone());
                                            status_update = Some((
                                                false,
                                                "Copied PartialTx JSON to clipboard.".into(),
                                            ));
                                        }
                                        if action_button(
                                            ui,
                                            p,
                                            "Finalize & Broadcast",
                                            Some(Icon::Send),
                                            ButtonTone::Primary,
                                            sum.ready_to_finalize,
                                            false,
                                        )
                                        .on_hover_text(if !sum.ready_to_finalize {
                                            "Collect required threshold signatures before finalizing"
                                        } else {
                                            "Finalize canonical TxAuth and broadcast via embedded node"
                                        })
                                        .clicked()
                                        {
                                            broadcast_final = true;
                                        }
                                    });

                                    section_heading(ui, p, "Save or Merge Cosigner Files");
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new("Save to:").color(p.text_muted));
                                        ui.add(
                                            egui::TextEdit::singleline(
                                                &mut self.multisig.save_file_path,
                                            )
                                            .desired_width(210.0),
                                        );
                                        if small_pill_button(ui, p, "Save File", None, None).clicked() {
                                            if let Some(ptx) = self.multisig.partial_tx.as_ref() {
                                                let path = PathBuf::from(
                                                    self.multisig.save_file_path.trim(),
                                                );
                                                match ptx.save(&path) {
                                                    Ok(()) => {
                                                        status_update = Some((
                                                            false,
                                                            format!(
                                                                "Saved PartialTx to {}",
                                                                path.display()
                                                            ),
                                                        ));
                                                    }
                                                    Err(e) => {
                                                        status_update = Some((
                                                            true,
                                                            format!("Save failed: {e}"),
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    });

                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new("Merge file:").color(p.text_muted));
                                        ui.add(
                                            egui::TextEdit::singleline(
                                                &mut self.multisig.merge_file_path,
                                            )
                                            .hint_text("./cosigner-partial.json")
                                            .desired_width(210.0),
                                        );
                                        if small_pill_button(ui, p, "Merge File", None, None).clicked()
                                        {
                                            let path = PathBuf::from(
                                                self.multisig.merge_file_path.trim(),
                                            );
                                            match self.multisig.merge_file(&path) {
                                                Ok(n) => {
                                                    status_update = Some((
                                                        false,
                                                        format!(
                                                            "Merged {n} new signature(s) from {}",
                                                            path.display()
                                                        ),
                                                    ));
                                                }
                                                Err(e) => {
                                                    status_update = Some((
                                                        true,
                                                        format!("Merge failed: {e}"),
                                                    ));
                                                }
                                            }
                                        }
                                    });

                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(
                                                &mut self.multisig.merge_json_input,
                                            )
                                            .hint_text("Or paste cosigner PartialTx JSON here…")
                                            .desired_width(320.0),
                                        );
                                        if small_pill_button(ui, p, "Merge JSON", None, None).clicked()
                                        {
                                            let raw = self.multisig.merge_json_input.clone();
                                            match self.multisig.merge_json(&raw) {
                                                Ok(n) => {
                                                    self.multisig.merge_json_input.clear();
                                                    status_update = Some((
                                                        false,
                                                        format!("Merged {n} new signature(s)."),
                                                    ));
                                                }
                                                Err(e) => {
                                                    status_update = Some((
                                                        true,
                                                        format!("Merge failed: {e}"),
                                                    ));
                                                }
                                            }
                                        }
                                    });
                                });
                            }
                            Err(e) => {
                                ui.label(RichText::new(e).color(p.danger));
                            }
                        }
                    }
                });
                ui.add_space(16.0);
            });

        if let Some(txt) = copy_text_req {
            ui.ctx().copy_text(txt);
        }
        if let Some(addr) = qr_req {
            self.dialog = Some(Dialog::Qr { address: addr });
        }
        if let Some(url) = open_url {
            self.open_explorer_url(&url);
        }
        if let Some(addr) = jump_send_to {
            self.view.send_to = addr;
            self.tab = Tab::Send;
        }
        if sign_active {
            let guard = self.active_wallet.lock().unwrap();
            if let Some(aw) = guard.as_ref() {
                match self.multisig.sign_loaded(&aw.wallet) {
                    Ok(added) => {
                        status_update = Some((
                            false,
                            format!("Added {added} SQIsign signature(s) from '{}'.", aw.name),
                        ));
                    }
                    Err(e) => status_update = Some((true, format!("Sign failed: {e}"))),
                }
            }
        }
        if refresh_vault {
            if let Some(desc) = self.multisig.derived_descriptor.clone() {
                if let Ok(h) = desc.addr_hash() {
                    match self.ctx.chain.try_lock() {
                        Ok(c) => {
                            let next_h = c.height().saturating_add(1);
                            let maturity = c.params.coinbase_maturity;
                            let utxos: Vec<SpendableUtxo> = c
                                .utxos_for_addresses(&[h])
                                .into_iter()
                                .map(|(op, u)| SpendableUtxo {
                                    mature: !u.is_coinbase
                                        || next_h >= op.height.saturating_add(maturity),
                                    outpoint: op,
                                    utxo: u,
                                })
                                .collect();
                            drop(c);
                            let n = utxos.len();
                            self.multisig.vault_utxos = utxos;
                            self.multisig.vault_error = None;
                            status_update = Some((false, format!("Fetched {n} vault UTXO(s).")));
                        }
                        Err(_) => {
                            let msg =
                                "Node is busy validating blocks; try refreshing vault UTXOs again in a moment."
                                    .to_string();
                            self.multisig.vault_error = Some(msg.clone());
                            status_update = Some((true, msg));
                        }
                    }
                }
            }
        }
        if broadcast_final {
            if let Some(ptx) = self.multisig.partial_tx.as_ref() {
                match ptx.finalize() {
                    Ok(tx) => {
                        let txid = hex::encode(tx.txid());
                        let bytes = tx.to_bytes().len();
                        match self.ctx.chain.try_lock() {
                            Ok(mut c) => {
                                let res = c.add_to_mempool(tx.clone());
                                drop(c);
                                match res {
                                    Ok(_) => {
                                        self.ctx.relay_tx(&tx, true);
                                        self.mark_wallet_dirty();
                                        status_update = Some((
                                            false,
                                            format!(
                                                "Finalized & broadcast multisig tx {} ({bytes} B) via embedded node.",
                                                short(&txid, 10)
                                            ),
                                        ));
                                    }
                                    Err(e) => {
                                        status_update =
                                            Some((true, format!("Broadcast failed: {e}")));
                                    }
                                }
                            }
                            Err(_) => {
                                status_update = Some((
                                    true,
                                    "Node is busy validating blocks; try broadcasting again in a moment."
                                        .into(),
                                ));
                            }
                        }
                    }
                    Err(e) => status_update = Some((true, format!("Finalize failed: {e}"))),
                }
            }
        }
        if let Some((is_err, msg)) = status_update {
            if is_err {
                self.set_err(msg);
            } else {
                self.set_ok(msg);
            }
        }
    }

    // ------------------------------------------------------------ tab: node & peers

    pub(crate) fn tab_node(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        egui::ScrollArea::vertical()
            .id_salt("node_tab_scroll")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;

                // 1. TOP KPI STRIP
                let height_val = format!("#{}", snap.height);
                let height_sub = format!("headers #{}", snap.header_height);
                let peers_val = format!("{}", snap.peer_infos.len());
                let peers_sub = format!("{} known in book", snap.known_peers.len());
                let mempool_val = format!("{} txs", snap.mempool_len);
                let mempool_sub = format!(
                    "{:.1} KB / {} MB",
                    snap.mempool_bytes as f64 / 1024.0,
                    MAX_MEMPOOL_BYTES / 1_000_000
                );
                let utxo_val = format!("{}", snap.utxo_count);
                let utxo_sub = format!("target 0x{:08x}", snap.target_bits);

                metric_tile_grid(
                    ui,
                    p,
                    &[
                        MetricTile {
                            title: "Chain Height",
                            value: &height_val,
                            subtitle: Some(&height_sub),
                            accent: p.accent,
                        },
                        MetricTile {
                            title: "Active Peers",
                            value: &peers_val,
                            subtitle: Some(&peers_sub),
                            accent: if snap.peer_infos.is_empty() {
                                p.warning
                            } else {
                                p.success
                            },
                        },
                        MetricTile {
                            title: "Mempool",
                            value: &mempool_val,
                            subtitle: Some(&mempool_sub),
                            accent: p.info,
                        },
                        MetricTile {
                            title: "UTXO Set",
                            value: &utxo_val,
                            subtitle: Some(&utxo_sub),
                            accent: p.cyan,
                        },
                    ],
                    155.0,
                );

                match self.node_sub_view {
                    NodeSubView::BlocksMempool => {
                        let mut open_url: Option<String> = None;

                        // FEE TIERS & MEMPOOL PRESSURE
                        compact_card(ui, p, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
                                card_eyebrow(ui, p, "Fee Presets (gr/B)");
                                pill_badge(
                                    ui,
                                    p,
                                    &format!("Min {} gr/B", snap.fee_presets.min),
                                    p.text_secondary,
                                );
                                pill_badge(
                                    ui,
                                    p,
                                    &format!("Normal {} gr/B", snap.fee_presets.normal),
                                    p.accent,
                                );
                                pill_badge(
                                    ui,
                                    p,
                                    &format!("Priority {} gr/B", snap.fee_presets.priority),
                                    p.info,
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "Pending: {} tx(s) · {:.1} KB / {} MB",
                                            snap.mempool_summary.count,
                                            snap.mempool_summary.bytes as f64 / 1024.0,
                                            MAX_MEMPOOL_BYTES / 1_000_000
                                        ))
                                        .font(FontId::new(11.5, FontFamily::Monospace))
                                        .color(p.text_muted),
                                    );
                                });
                            });
                        });

                        // RECENT BLOCKS
                        card(ui, p, |ui| {
                            ui.horizontal(|ui| {
                                card_eyebrow(ui, p, "Recent Blocks");
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    pill_badge(
                                        ui,
                                        p,
                                        &format!("Tip #{}" , snap.height),
                                        p.accent,
                                    );
                                });
                            });
                            ui.add_space(8.0);
                            if snap.recent_blocks.is_empty() {
                                ui.label(
                                    RichText::new("No blocks recorded yet.")
                                        .font(FontId::new(12.0, FontFamily::Proportional))
                                        .color(p.text_muted),
                                );
                            } else {
                                let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(460.0);
                                let (tracks, total_w) = resolve_tracks(
                                    inner_w,
                                    LEDGER_COL_GAP,
                                    &[
                                        (ColSpec::Fixed(96.0), Align::LEFT),
                                        (ColSpec::Flex(1.0, 200.0), Align::LEFT),
                                        (ColSpec::Fixed(164.0), Align::RIGHT),
                                    ],
                                );
                                egui::ScrollArea::horizontal()
                                    .id_salt("recent_blocks_hscroll")
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        render_locked_header(
                                            ui,
                                            p,
                                            &tracks,
                                            &["Height", "Block Hash & Payload", "Timestamp"],
                                            total_w,
                                        );
                                        for (h, hash, txs, bytes, ts) in &snap.recent_blocks {
                                            let h_url = explorer::block_height_url(*h);
                                            let h_tip = explorer::explorer_tooltip(
                                                &format!("block #{h}"),
                                                &h_url,
                                                self.network,
                                            );
                                            let hash_url = explorer::block_hash_url(hash);
                                            let hash_tip = explorer::explorer_tooltip(
                                                "block",
                                                &hash_url,
                                                self.network,
                                            );
                                            render_locked_row(
                                                ui,
                                                p,
                                                50.0,
                                                total_w,
                                                false,
                                                false,
                                                &tracks,
                                                |col_idx, ui, cell_rect| match col_idx {
                                                    0 => {
                                                        ui.spacing_mut().item_spacing.y = 2.0;
                                                        if explorer_link(
                                                            ui,
                                                            p,
                                                            &format!("#{h}"),
                                                            FontId::new(
                                                                12.5,
                                                                FontFamily::Monospace,
                                                            ),
                                                            p.accent,
                                                            &h_tip,
                                                        )
                                                        .clicked()
                                                        {
                                                            open_url = Some(h_url.clone());
                                                        }
                                                        ui.label(
                                                            RichText::new(format!("{txs} tx(s)"))
                                                                .font(FontId::new(
                                                                    10.5,
                                                                    FontFamily::Monospace,
                                                                ))
                                                                .color(p.text_muted),
                                                        );
                                                    }
                                                    1 => {
                                                        ui.spacing_mut().item_spacing.y = 2.0;
                                                        let shown_hash = fit_str_middle(
                                                            hash,
                                                            (cell_rect.width() - 22.0).max(110.0),
                                                            7.2,
                                                            10,
                                                        );
                                                        if explorer_link(
                                                            ui,
                                                            p,
                                                            &shown_hash,
                                                            FontId::new(
                                                                12.0,
                                                                FontFamily::Monospace,
                                                            ),
                                                            p.text_primary,
                                                            &hash_tip,
                                                        )
                                                        .clicked()
                                                        {
                                                            open_url = Some(hash_url.clone());
                                                        }
                                                        ui.label(
                                                            RichText::new(format!("{bytes} B"))
                                                                .font(FontId::new(
                                                                    10.5,
                                                                    FontFamily::Monospace,
                                                                ))
                                                                .color(p.text_muted),
                                                        );
                                                    }
                                                    _ => {
                                                        ui.spacing_mut().item_spacing.y = 2.0;
                                                        ui.label(
                                                            RichText::new(fmt_time(*ts))
                                                                .font(FontId::new(
                                                                    12.0,
                                                                    FontFamily::Monospace,
                                                                ))
                                                                .color(p.text_secondary),
                                                        );
                                                        ui.label(
                                                            RichText::new("Validated")
                                                                .font(FontId::new(
                                                                    10.5,
                                                                    FontFamily::Proportional,
                                                                ))
                                                                .color(p.text_muted),
                                                        );
                                                    }
                                                },
                                            );
                                        }
                                    });
                            }
                        });

                        // PENDING MEMPOOL
                        card(ui, p, |ui| {
                            card_eyebrow(
                                ui,
                                p,
                                &format!(
                                    "Pending Mempool Transactions ({} txs · {} B)",
                                    snap.mempool_summary.count, snap.mempool_summary.bytes
                                ),
                            );
                            ui.add_space(8.0);
                            if snap.mempool_summary.txs.is_empty() {
                                inset_well(ui, p, |ui| {
                                    ui.label(
                                        RichText::new("Mempool is currently empty — all transactions have been confirmed into blocks.")
                                            .font(FontId::new(12.0, FontFamily::Proportional))
                                            .color(p.text_muted),
                                    );
                                });
                            } else {
                                let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(460.0);
                                let (tracks, total_w) = resolve_tracks(
                                    inner_w,
                                    LEDGER_COL_GAP,
                                    &[
                                        (ColSpec::Flex(1.0, 200.0), Align::LEFT),
                                        (ColSpec::Fixed(108.0), Align::LEFT),
                                        (ColSpec::Fixed(152.0), Align::RIGHT),
                                    ],
                                );
                                egui::ScrollArea::horizontal()
                                    .id_salt("mempool_hscroll")
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        render_locked_header(
                                            ui,
                                            p,
                                            &tracks,
                                            &["Transaction ID", "I/O & Size", "Fee & Rate"],
                                            total_w,
                                        );
                                        for m in &snap.mempool_summary.txs {
                                            let tx_url = explorer::tx_url(&m.txid);
                                            let tx_tip = explorer::explorer_tooltip(
                                                "transaction",
                                                &tx_url,
                                                self.network,
                                            );
                                            render_locked_row(
                                                ui,
                                                p,
                                                50.0,
                                                total_w,
                                                false,
                                                false,
                                                &tracks,
                                                |col_idx, ui, cell_rect| match col_idx {
                                                    0 => {
                                                        ui.spacing_mut().item_spacing.y = 2.0;
                                                        let shown_tx = fit_str_middle(
                                                            &m.txid,
                                                            (cell_rect.width() - 22.0).max(110.0),
                                                            7.2,
                                                            10,
                                                        );
                                                        if explorer_link(
                                                            ui,
                                                            p,
                                                            &shown_tx,
                                                            FontId::new(
                                                                12.0,
                                                                FontFamily::Monospace,
                                                            ),
                                                            p.text_primary,
                                                            &tx_tip,
                                                        )
                                                        .clicked()
                                                        {
                                                            open_url = Some(tx_url.clone());
                                                        }
                                                        ui.label(
                                                            RichText::new("Pending confirmation")
                                                                .font(FontId::new(
                                                                    10.5,
                                                                    FontFamily::Proportional,
                                                                ))
                                                                .color(p.warning),
                                                        );
                                                    }
                                                    1 => {
                                                        ui.spacing_mut().item_spacing.y = 2.0;
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{}/{} I/O",
                                                                m.inputs, m.outputs
                                                            ))
                                                            .font(FontId::new(
                                                                12.0,
                                                                FontFamily::Monospace,
                                                            ))
                                                            .color(p.text_secondary),
                                                        );
                                                        ui.label(
                                                            RichText::new(format!("{} B", m.bytes))
                                                                .font(FontId::new(
                                                                    10.5,
                                                                    FontFamily::Monospace,
                                                                ))
                                                                .color(p.text_muted),
                                                        );
                                                    }
                                                    _ => {
                                                        ui.spacing_mut().item_spacing.y = 2.0;
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{} gr",
                                                                fmt_grains(m.fee)
                                                            ))
                                                            .font(FontId::new(
                                                                12.0,
                                                                FontFamily::Monospace,
                                                            ))
                                                            .color(p.text_primary),
                                                        );
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{:.2} gr/B",
                                                                m.fee_per_byte
                                                            ))
                                                            .font(FontId::new(
                                                                10.5,
                                                                FontFamily::Monospace,
                                                            ))
                                                            .color(p.warning),
                                                        );
                                                    }
                                                },
                                            );
                                        }
                                    });
                            }
                        });

                        if let Some(url) = open_url {
                            self.open_explorer_url(&url);
                        }
                        return;
                    }
                    NodeSubView::Peers => {}
                }

                // 2. PEERS & ADDRESS BOOK (side-by-side on wide displays)
                card(ui, p, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        ui.label(
                            RichText::new("P2P Connectivity")
                                .font(FontId::new(15.0, font_bold()))
                                .color(p.text_primary),
                        );
                        pill_badge(
                            ui,
                            p,
                            &format!("Dandelion++ stem: {}", snap.dandelion_stem_len),
                            p.accent,
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if action_button(
                                ui,
                                p,
                                "Connect & Sync",
                                Some(Icon::Plus),
                                ButtonTone::Primary,
                                !self.new_peer.trim().is_empty(),
                                false,
                            )
                            .clicked()
                            {
                                let peer = self.new_peer.trim().to_string();
                                if !peer.is_empty() {
                                    match self.ctx.add_peer(&peer) {
                                        Ok(()) => {
                                            self.set_ok(format!("Connecting & syncing with {peer}…"));
                                            self.new_peer.clear();
                                        }
                                        Err(e) => self.set_err(e),
                                    }
                                }
                            }
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_peer)
                                    .font(FontId::new(12.5, FontFamily::Monospace))
                                    .hint_text("127.0.0.1:28333")
                                    .desired_width(210.0),
                            );
                        });
                    });

                    ui.add_space(12.0);

                    let active_by_addr: HashMap<String, (u64, Option<u64>)> = snap
                        .peer_infos
                        .iter()
                        .flat_map(|info| {
                            let tel = (info.best_height, info.rtt_ms);
                            let mut keys = vec![(info.addr.clone(), tel)];
                            if let Some(ref adv) = info.advertised_addr {
                                keys.push((adv.clone(), tel));
                            }
                            keys
                        })
                        .collect();

                    let active_book_count = snap
                        .known_peers
                        .iter()
                        .filter(|kp| active_by_addr.contains_key(kp.as_str()))
                        .count();
                    let disconnected_peers: Vec<String> = snap
                        .known_peers
                        .iter()
                        .filter(|kp| !active_by_addr.contains_key(kp.as_str()))
                        .cloned()
                        .collect();

                    let q = self.peer_book_query.trim().to_lowercase();
                    let mut filtered_book: Vec<(String, Option<(u64, Option<u64>)>)> = snap
                        .known_peers
                        .iter()
                        .filter(|kp| q.is_empty() || kp.to_lowercase().contains(&q))
                        .map(|kp| {
                            let tel = active_by_addr.get(kp.as_str()).copied();
                            (kp.clone(), tel)
                        })
                        .collect();
                    filtered_book.sort_by(|a, b| {
                        b.1.is_some()
                            .cmp(&a.1.is_some())
                            .then_with(|| a.0.cmp(&b.0))
                    });

                    let mut book_copied: Option<String> = None;

                    let render_sessions = |app: &mut Self, ui: &mut Ui| {
                        inset_well(ui, p, |ui| {
                            ui.horizontal(|ui| {
                                card_eyebrow(ui, p, "Active P2P Sessions");
                                pill_badge(
                                    ui,
                                    p,
                                    &format!("{} active", snap.peer_infos.len()),
                                    if snap.peer_infos.is_empty() {
                                        p.text_muted
                                    } else {
                                        p.success
                                    },
                                );
                            });
                            ui.add_space(8.0);
                            if snap.peer_infos.is_empty() {
                                ui.label(
                                    RichText::new("No active persistent sessions yet. Add a peer or dial from the book.")
                                        .font(FontId::new(12.0, FontFamily::Proportional))
                                        .color(p.text_muted),
                                );
                                return;
                            }

                            let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(340.0);
                            let (tracks, total_w) = resolve_tracks(
                                inner_w,
                                LEDGER_COL_GAP,
                                &[
                                    (ColSpec::Flex(1.0, 140.0), Align::LEFT),
                                    (ColSpec::Fixed(86.0), Align::LEFT),
                                    (ColSpec::Fixed(84.0), Align::RIGHT),
                                ],
                            );
                            egui::ScrollArea::vertical()
                                .id_salt("peers_sessions_scroll")
                                .max_height(260.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    render_locked_header(
                                        ui,
                                        p,
                                        &tracks,
                                        &["Peer Endpoint", "Height & RTT", "Action"],
                                        total_w,
                                    );
                                    for peer in &snap.peer_infos {
                                        let label =
                                            peer.advertised_addr.as_deref().unwrap_or(&peer.addr);
                                        let rtt_str = peer
                                            .rtt_ms
                                            .map(|ms| format!("{ms} ms"))
                                            .unwrap_or_else(|| "—".into());
                                        render_locked_row(
                                            ui,
                                            p,
                                            50.0,
                                            total_w,
                                            false,
                                            false,
                                            &tracks,
                                            |col_idx, ui, _cell_rect| match col_idx {
                                                0 => {
                                                    ui.spacing_mut().item_spacing.y = 2.0;
                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 6.0;
                                                        status_dot(ui, p.success, false);
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(label)
                                                                    .font(FontId::new(
                                                                        12.0,
                                                                        FontFamily::Monospace,
                                                                    ))
                                                                    .color(p.text_primary),
                                                            )
                                                            .truncate(),
                                                        );
                                                    });
                                                    let dir_str = match peer.direction {
                                                        PeerDirection::Outbound => "OUT",
                                                        PeerDirection::Inbound => "IN",
                                                    };
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{dir_str} · up {}",
                                                            fmt_duration_compact(
                                                                peer.connected_secs
                                                            )
                                                        ))
                                                        .font(FontId::new(
                                                            10.5,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(p.text_muted),
                                                    );
                                                }
                                                1 => {
                                                    ui.spacing_mut().item_spacing.y = 2.0;
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "#{}",
                                                            peer.best_height
                                                        ))
                                                        .font(FontId::new(
                                                            12.0,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(p.text_primary),
                                                    );
                                                    let score_txt = if peer.misbehavior_score >= 50
                                                    {
                                                        format!(
                                                            "{rtt_str} · {}!",
                                                            peer.misbehavior_score
                                                        )
                                                    } else {
                                                        rtt_str.clone()
                                                    };
                                                    ui.label(
                                                        RichText::new(score_txt)
                                                            .font(FontId::new(
                                                                10.5,
                                                                FontFamily::Monospace,
                                                            ))
                                                            .color(if peer.misbehavior_score >= 50 {
                                                                p.warning
                                                            } else {
                                                                p.text_muted
                                                            }),
                                                    );
                                                }
                                                _ => {
                                                    if small_pill_button(
                                                        ui,
                                                        p,
                                                        "Sync",
                                                        Some(Icon::Refresh),
                                                        None,
                                                    )
                                                    .clicked()
                                                    {
                                                        let ctx = Arc::clone(&app.ctx);
                                                        let target = label.to_string();
                                                        thread::spawn(move || {
                                                            ctx.sync_from_peer(&target)
                                                        });
                                                        app.set_ok(format!(
                                                            "Syncing headers/blocks with {label}…"
                                                        ));
                                                    }
                                                }
                                            },
                                        );
                                    }
                                });
                        });
                    };

                    let render_book = |app: &mut Self, ui: &mut Ui, book_copied: &mut Option<String>| {
                        inset_well(ui, p, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                                card_eyebrow(ui, p, "Known Peer Book");
                                pill_badge(
                                    ui,
                                    p,
                                    &format!("{active_book_count}/{}", snap.known_peers.len()),
                                    if active_book_count > 0 {
                                        p.success
                                    } else {
                                        p.text_muted
                                    },
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if !disconnected_peers.is_empty()
                                        && small_pill_button(
                                            ui,
                                            p,
                                            "Dial Saved",
                                            Some(Icon::Refresh),
                                            Some(p.accent),
                                        )
                                        .on_hover_text(
                                            "Dial disconnected peers from the saved address book",
                                        )
                                        .clicked()
                                    {
                                        let mut attempted = 0usize;
                                        let mut last_err = None;
                                        for kp in disconnected_peers.iter().take(8) {
                                            match app.ctx.add_peer(kp) {
                                                Ok(()) => attempted += 1,
                                                Err(e) => last_err = Some(e),
                                            }
                                        }
                                        if attempted > 0 {
                                            app.set_ok(format!(
                                                "Dialing {attempted} saved peer(s)…"
                                            ));
                                        } else if let Some(err) = last_err {
                                            app.set_err(err);
                                        }
                                    }
                                });
                            });
                            if !snap.known_peers.is_empty() {
                                ui.add_space(6.0);
                                search_input(
                                    ui,
                                    p,
                                    &mut app.peer_book_query,
                                    "Filter known peers…",
                                    ui.available_width().min(260.0),
                                );
                            }
                            ui.add_space(8.0);

                            if snap.known_peers.is_empty() {
                                ui.label(
                                    RichText::new("No saved peers yet — peers learned via P2P appear here.")
                                        .font(FontId::new(12.0, FontFamily::Proportional))
                                        .color(p.text_muted),
                                );
                            } else if filtered_book.is_empty() {
                                ui.label(
                                    RichText::new("No saved peers match your filter.")
                                        .font(FontId::new(12.0, FontFamily::Proportional))
                                        .color(p.text_muted),
                                );
                            } else {
                                let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(340.0);
                                let (tracks, total_w) = resolve_tracks(
                                    inner_w,
                                    LEDGER_COL_GAP,
                                    &[
                                        (ColSpec::Flex(1.0, 140.0), Align::LEFT),
                                        (ColSpec::Fixed(94.0), Align::LEFT),
                                        (ColSpec::Fixed(104.0), Align::RIGHT),
                                    ],
                                );
                                egui::ScrollArea::vertical()
                                    .id_salt("known_peer_book_scroll")
                                    .max_height(260.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        render_locked_header(
                                            ui,
                                            p,
                                            &tracks,
                                            &["Saved Endpoint", "Telemetry", "Actions"],
                                            total_w,
                                        );
                                        for (kp, tel) in &filtered_book {
                                            let is_active = tel.is_some();
                                            let is_copied = app.was_just_copied(kp);
                                            render_locked_row(
                                                ui,
                                                p,
                                                50.0,
                                                total_w,
                                                false,
                                                false,
                                                &tracks,
                                                |col_idx, ui, _cell_rect| match col_idx {
                                                    0 => {
                                                        ui.spacing_mut().item_spacing.y = 2.0;
                                                        ui.horizontal(|ui| {
                                                            ui.spacing_mut().item_spacing.x = 6.0;
                                                            status_dot(
                                                                ui,
                                                                if is_active {
                                                                    p.success
                                                                } else {
                                                                    p.text_muted
                                                                },
                                                                false,
                                                            );
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(kp)
                                                                        .font(FontId::new(
                                                                            12.0,
                                                                            FontFamily::Monospace,
                                                                        ))
                                                                        .color(if is_active {
                                                                            p.text_primary
                                                                        } else {
                                                                            p.text_secondary
                                                                        }),
                                                                )
                                                                .truncate(),
                                                            );
                                                        });
                                                        ui.label(
                                                            RichText::new(if is_active {
                                                                "Connected"
                                                            } else {
                                                                "Saved in book"
                                                            })
                                                            .font(FontId::new(
                                                                10.5,
                                                                FontFamily::Proportional,
                                                            ))
                                                            .color(if is_active {
                                                                p.success
                                                            } else {
                                                                p.text_muted
                                                            }),
                                                        );
                                                    }
                                                    1 => {
                                                        ui.spacing_mut().item_spacing.y = 2.0;
                                                        if let Some((bh, rtt_ms)) = tel {
                                                            ui.label(
                                                                RichText::new(format!("#{bh}"))
                                                                    .font(FontId::new(
                                                                        12.0,
                                                                        FontFamily::Monospace,
                                                                    ))
                                                                    .color(p.text_primary),
                                                            );
                                                            let rtt_txt = rtt_ms
                                                                .map(|ms| format!("{ms} ms"))
                                                                .unwrap_or_else(|| "—".into());
                                                            ui.label(
                                                                RichText::new(rtt_txt)
                                                                    .font(FontId::new(
                                                                        10.5,
                                                                        FontFamily::Monospace,
                                                                    ))
                                                                    .color(p.text_muted),
                                                            );
                                                        } else {
                                                            ui.label(
                                                                RichText::new("Idle")
                                                                    .font(FontId::new(
                                                                        11.5,
                                                                        FontFamily::Proportional,
                                                                    ))
                                                                    .color(p.text_muted),
                                                            );
                                                            ui.label(
                                                                RichText::new("Ready to dial")
                                                                    .font(FontId::new(
                                                                        10.5,
                                                                        FontFamily::Proportional,
                                                                    ))
                                                                    .color(p.text_muted),
                                                            );
                                                        }
                                                    }
                                                    _ => {
                                                        ui.horizontal(|ui| {
                                                            ui.spacing_mut().item_spacing.x = 4.0;
                                                            if icon_button(
                                                                ui,
                                                                p,
                                                                if is_copied {
                                                                    Icon::Check
                                                                } else {
                                                                    Icon::Copy
                                                                },
                                                                22.0,
                                                                if is_copied {
                                                                    "Copied!"
                                                                } else {
                                                                    "Copy peer address"
                                                                },
                                                            )
                                                            .clicked()
                                                            {
                                                                *book_copied = Some(kp.clone());
                                                            }
                                                            if is_active {
                                                                if small_pill_button(
                                                                    ui,
                                                                    p,
                                                                    "Sync",
                                                                    Some(Icon::Refresh),
                                                                    None,
                                                                )
                                                                .clicked()
                                                                {
                                                                    let ctx = Arc::clone(&app.ctx);
                                                                    let target = kp.clone();
                                                                    thread::spawn(move || {
                                                                        ctx.sync_from_peer(&target)
                                                                    });
                                                                    app.set_ok(format!(
                                                                        "Syncing with {kp}…"
                                                                    ));
                                                                }
                                                            } else if small_pill_button(
                                                                ui,
                                                                p,
                                                                "Dial",
                                                                Some(Icon::Plus),
                                                                Some(p.accent),
                                                            )
                                                            .clicked()
                                                            {
                                                                match app.ctx.add_peer(kp) {
                                                                    Ok(()) => app.set_ok(format!(
                                                                        "Connecting to {kp}…"
                                                                    )),
                                                                    Err(e) => app.set_err(e),
                                                                }
                                                            }
                                                        });
                                                    }
                                                },
                                            );
                                        }
                                    });
                            }
                        });
                    };

                    if ui.available_width() >= 920.0 {
                        ui.columns(2, |cols| {
                            render_sessions(self, &mut cols[0]);
                            render_book(self, &mut cols[1], &mut book_copied);
                        });
                    } else {
                        render_sessions(self, ui);
                        ui.add_space(10.0);
                        render_book(self, ui, &mut book_copied);
                    }

                    if let Some(addr) = book_copied {
                        ui.ctx().copy_text(addr.clone());
                        self.mark_copied(&addr);
                        self.set_ok(format!("Copied peer address {addr}."));
                    }

                    if !snap.ban_list.is_empty() {
                        ui.add_space(12.0);
                        section_heading(ui, p, &format!("Banned IPs ({})", snap.ban_list.len()));
                        let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(460.0);
                        let (tracks, total_w) = resolve_tracks(
                            inner_w,
                            LEDGER_COL_GAP,
                            &[
                                (ColSpec::Fixed(148.0), Align::LEFT),
                                (ColSpec::Flex(1.0, 180.0), Align::LEFT),
                                (ColSpec::Fixed(86.0), Align::RIGHT),
                            ],
                        );
                        render_locked_header(
                            ui,
                            p,
                            &tracks,
                            &["IP & Score", "Ban Reason", "Action"],
                            total_w,
                        );
                        for b in &snap.ban_list {
                            render_locked_row(
                                ui,
                                p,
                                50.0,
                                total_w,
                                false,
                                false,
                                &tracks,
                                |col_idx, ui, _cell_rect| match col_idx {
                                    0 => {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        ui.label(
                                            RichText::new(&b.ip)
                                                .font(FontId::new(12.0, FontFamily::Monospace))
                                                .color(p.text_primary),
                                        );
                                        ui.label(
                                            RichText::new(format!("Score {}", b.score))
                                                .font(FontId::new(10.5, FontFamily::Monospace))
                                                .color(p.warning),
                                        );
                                    }
                                    1 => {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&b.reason).color(p.text_secondary),
                                            )
                                            .truncate(),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "Remaining {}",
                                                fmt_duration_compact(b.remaining_secs)
                                            ))
                                            .font(FontId::new(10.5, FontFamily::Monospace))
                                            .color(p.text_muted),
                                        );
                                    }
                                    _ => {
                                        if small_pill_button(ui, p, "Unban", None, Some(p.danger))
                                            .clicked()
                                        {
                                            if let Ok(ip) = b.ip.parse() {
                                                self.ctx.unban_ip(ip);
                                                self.set_ok(format!("Unbanned {}", b.ip));
                                            }
                                        }
                                    }
                                },
                            );
                        }
                    }
                });

                let mut open_url: Option<String> = None;

                // 4. STORAGE, ENDPOINTS & GENESIS PARAMETERS
                card(ui, p, |ui| {
                    card_eyebrow(ui, p, "Node, Storage & Consensus Parameters");
                    ui.add_space(10.0);
                    let storage_text = match self.static_info.prune_keep {
                        Some(keep) => format!(
                            "redb (pruned: keep last {keep} blocks · pruned below #{})",
                            snap.pruned_below
                        ),
                        None => format!(
                            "redb (full archive · txindex={})",
                            if snap.txindex { "enabled" } else { "disabled" }
                        ),
                    };

                    inset_well(ui, p, |ui| {
                        egui::Grid::new("node_chain_stats_grid")
                            .spacing([18.0, 8.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("Data Directory").color(p.text_muted));
                                ui.label(
                                    RichText::new(self.data_dir.display().to_string())
                                        .font(FontId::new(12.0, FontFamily::Monospace)),
                                );
                                ui.end_row();

                                ui.label(RichText::new("P2P / RPC").color(p.text_muted));
                                ui.label(
                                    RichText::new(format!(
                                        "{}  ·  RPC {} (.cookie)",
                                        snap.effective_listen_addr, self.rpc_addr
                                    ))
                                    .font(FontId::new(12.0, FontFamily::Monospace)),
                                );
                                ui.end_row();

                                ui.label(RichText::new("Tip Hash").color(p.text_muted));
                                if snap.tip_hash.is_empty() {
                                    ui.monospace("—");
                                } else {
                                    let tip_url = explorer::block_hash_url(&snap.tip_hash);
                                    let tip_t = explorer::explorer_tooltip(
                                        "tip block",
                                        &tip_url,
                                        self.network,
                                    );
                                    if explorer_link(
                                        ui,
                                        p,
                                        &snap.tip_hash,
                                        FontId::new(12.0, FontFamily::Monospace),
                                        p.text_primary,
                                        &tip_t,
                                    )
                                    .clicked()
                                    {
                                        open_url = Some(tip_url);
                                    }
                                }
                                ui.end_row();

                                ui.label(RichText::new("Genesis Hash").color(p.text_muted));
                                ui.horizontal(|ui| {
                                    let gen_url =
                                        explorer::block_hash_url(&self.static_info.genesis_hash);
                                    let gen_tip = explorer::explorer_tooltip(
                                        "genesis block",
                                        &gen_url,
                                        self.network,
                                    );
                                    if explorer_link(
                                        ui,
                                        p,
                                        &self.static_info.genesis_hash,
                                        FontId::new(12.0, FontFamily::Monospace),
                                        p.text_primary,
                                        &gen_tip,
                                    )
                                    .clicked()
                                    {
                                        open_url = Some(gen_url);
                                    }
                                    if small_pill_button(ui, p, "Copy", Some(Icon::Copy), None)
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(self.static_info.genesis_hash.clone());
                                        self.set_ok("Genesis hash copied.");
                                    }
                                });
                                ui.end_row();

                                ui.label(RichText::new("Genesis Time").color(p.text_muted));
                                ui.monospace(format!(
                                    "{} ({})",
                                    self.static_info.genesis_ts,
                                    fmt_time(self.static_info.genesis_ts)
                                ));
                                ui.end_row();

                                ui.label(RichText::new("Epoch-0 RX Seed").color(p.text_muted));
                                ui.monospace(&self.static_info.epoch0_seed);
                                ui.end_row();

                                ui.label(RichText::new("Storage").color(p.text_muted));
                                ui.label(storage_text);
                                ui.end_row();

                                ui.label(RichText::new("Fee Presets").color(p.text_muted));
                                ui.monospace(format!(
                                    "Min {} · Normal {} · Priority {} gr/B",
                                    snap.fee_presets.min,
                                    snap.fee_presets.normal,
                                    snap.fee_presets.priority
                                ));
                                ui.end_row();

                                ui.label(RichText::new("Monetary Policy").color(p.text_muted));
                                scruple_label(
                                    ui,
                                    p,
                                    &format!(
                                        "{} / block forever · 5-min target · {} KB cap · dust {}",
                                        fmt_xsl_sym(BLOCK_REWARD),
                                        MAX_BLOCK_SIZE / 1000,
                                        fmt_xsl_sym(DUST_FLOOR)
                                    ),
                                    FontId::new(13.0, FontFamily::Proportional),
                                    p.text_primary,
                                );
                                ui.end_row();
                            });
                    });
                });
                if let Some(url) = open_url {
                    self.open_explorer_url(&url);
                }

                // 5. ADVANCED / RECOVERY (COLLAPSED BY DEFAULT)
                let pending_meta = {
                    let guard = self.active_wallet.lock().unwrap();
                    guard
                        .as_ref()
                        .map(|aw| (aw.name.clone(), aw.wallet.pending_spent.len()))
                };
                if let Some((wallet_name, lock_count)) = pending_meta {
                    let pending_outgoing = snap
                        .wallet_balance
                        .map(|b| b.pending_outgoing)
                        .unwrap_or(0);
                    let has_pending = lock_count > 0 || pending_outgoing > 0;
                    card(ui, p, |ui| {
                        egui::CollapsingHeader::new(
                            RichText::new("Advanced / Recovery")
                                .font(FontId::new(13.5, font_semibold()))
                                .color(p.text_secondary),
                        )
                        .id_salt("node_advanced_recovery")
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.add_space(6.0);
                            inset_well(ui, p, |ui| {
                                ui.spacing_mut().item_spacing.y = 6.0;
                                ui.label(
                                    RichText::new(
                                        "Escape hatch: only use if a broadcast transaction was dropped from the mempool.",
                                    )
                                    .font(FontId::new(12.0, FontFamily::Proportional))
                                    .color(p.text_muted),
                                );
                                ui.horizontal(|ui| {
                                    let status_text = if has_pending {
                                        format!(
                                            "{wallet_name}: {lock_count} pending outgoing UTXO lock(s) ({})",
                                            fmt_xsl_sym(pending_outgoing)
                                        )
                                    } else {
                                        format!("{wallet_name}: no pending outgoing UTXO locks.")
                                    };
                                    scruple_label(
                                        ui,
                                        p,
                                        &status_text,
                                        FontId::new(12.0, FontFamily::Proportional),
                                        if has_pending { p.info } else { p.text_muted },
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if small_pill_button(
                                            ui,
                                            p,
                                            "Backup Seed",
                                            Some(Icon::Key),
                                            None,
                                        )
                                        .on_hover_text("View recovery phrase / seed backup")
                                        .clicked()
                                        {
                                            self.open_backup_seed_dialog();
                                        }
                                        ui.add_enabled_ui(has_pending, |ui| {
                                            if small_pill_button(
                                                ui,
                                                p,
                                                "Clear Pending Locks",
                                                None,
                                                Some(p.warning),
                                            )
                                            .clicked()
                                            {
                                                {
                                                    let mut guard =
                                                        self.active_wallet.lock().unwrap();
                                                    if let Some(aw) = guard.as_mut() {
                                                        aw.wallet.clear_pending_spent();
                                                        let _ = aw.save_locked();
                                                    }
                                                }
                                                self.mark_wallet_dirty();
                                                self.set_ok("Cleared pending outgoing UTXO locks.");
                                            }
                                        });
                                    });
                                });
                            });
                        });
                    });
                }

                ui.add_space(16.0);
            });
    }

    // ------------------------------------------------------------ empty state helper

    fn render_wallet_required_empty(&mut self, ui: &mut Ui, p: &Palette, message: &str) {
        card(ui, p, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                paint_icon(ui.painter(), ic_r, Icon::Wallet, p.text_muted);
                ui.add_space(8.0);
                ui.label(
                    RichText::new("No Wallet Open")
                        .font(FontId::new(16.0, font_bold()))
                        .color(p.text_primary),
                );
                ui.add_space(4.0);
                ui.label(RichText::new(message).color(p.text_secondary));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    let pad = ((ui.available_width() - 320.0) * 0.5).max(0.0);
                    ui.add_space(pad);
                    let direct = self
                        .explicit_wallet_path
                        .as_ref()
                        .filter(|path| !path.exists())
                        .cloned();
                    if action_button(
                        ui,
                        p,
                        "Create Wallet",
                        Some(Icon::Plus),
                        ButtonTone::Primary,
                        true,
                        false,
                    )
                    .clicked()
                    {
                        self.open_create_dialog(direct.clone());
                    }
                    if action_button(
                        ui,
                        p,
                        "Import 24 Words",
                        Some(Icon::Import),
                        ButtonTone::Secondary,
                        true,
                        false,
                    )
                    .clicked()
                    {
                        self.open_import_dialog(direct);
                    }
                });
                ui.add_space(24.0);
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{fit_str_middle, fmt_duration_compact};

    #[test]
    fn fit_str_middle_reveals_full_or_scales_by_column_width() {
        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(fit_str_middle(hash, 600.0, 7.3, 8), hash);

        let medium = fit_str_middle(hash, 260.0, 7.3, 8);
        assert!(medium.contains('…'));
        assert!(medium.len() > 20 && medium.len() < hash.len());

        let narrow = fit_str_middle(hash, 90.0, 7.3, 8);
        assert_eq!(narrow, "01234567…89abcdef");
    }

    #[test]
    fn fmt_duration_compact_formats_seconds_minutes_hours_days() {
        assert_eq!(fmt_duration_compact(45), "45s");
        assert_eq!(fmt_duration_compact(125), "2m 05s");
        assert_eq!(fmt_duration_compact(7380), "2h 03m");
        assert_eq!(fmt_duration_compact(90_000), "1d 1h");
    }
}
