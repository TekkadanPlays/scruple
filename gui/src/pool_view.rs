//! Dedicated Mining Pool dashboard (`Tab::Pool`) and structured pool profile editor.

use std::sync::atomic::Ordering;

use eframe::egui::{self, Align, FontFamily, FontId, Layout, Margin, RichText, Ui, Vec2};

use scruple::crypto::parse_address_for_network;
use scruple::params::TICKER;
use scruple::pool::{
    is_unencrypted_remote_pool_url, validate_pool_url, PoolRestOverview, PoolWorkerSummary,
    PROTOCOL_VERSION,
};

use crate::explorer;
use crate::icons::{paint_icon, Icon};
use crate::ledger_ui::{
    render_locked_header, render_locked_row, resolve_tracks, tabular_xsl_label, ColSpec,
    LEDGER_COL_GAP, LEDGER_PAD_X,
};
use crate::snapshot::{target_expected_hashes, UiSnapshot};
use crate::theme::{font_bold, font_semibold, Palette};
use crate::ui_kit::{
    action_button, card, card_eyebrow, explorer_link, inset_well, metric_tile_grid, pill_badge,
    progress_bar, segmented_control, small_pill_button, sparkline_chart, status_pill, ButtonTone,
    MetricTile,
};
use crate::visualizer::{
    fmt_compact_num, fmt_duration_short, fmt_hashrate, merge_pool_telemetry, now_unix_secs,
    MergedPoolTelemetry,
};
use crate::{fmt_xsl, fmt_xsl_sym, short, ScrupleApp, Tab};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PoolSubTab {
    RoundAndHistory,
    FleetAndScores,
    BlocksAndPayouts,
}

impl ScrupleApp {
    /// Clean 2x2 labeled pool configuration form shared between `Overview` and `Pool`.
    pub(crate) fn render_pool_profile_editor(
        &mut self,
        ui: &mut Ui,
        snap: &UiSnapshot,
        p: &Palette,
    ) {
        let is_editing = self.editing_pool_idx.is_some();
        let form_title = if is_editing {
            "Edit Saved Pool Profile"
        } else {
            "Add Pool Profile"
        };

        let active_wallet_addr = self
            .next_unused_receive_preview(snap)
            .map(|(_, addr, _)| addr)
            .or_else(|| {
                let guard = self.active_wallet.lock().unwrap();
                guard.as_ref().and_then(|aw| {
                    aw.wallet
                        .keys
                        .iter()
                        .find(|k| !k.is_change())
                        .or_else(|| aw.wallet.keys.first())
                        .map(|k| k.address.clone())
                })
            });

        ui.horizontal(|ui| {
            card_eyebrow(ui, p, form_title);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                pill_badge(ui, p, PROTOCOL_VERSION, p.info);
            });
        });
        ui.add_space(8.0);

        let url_trimmed = self.new_pool_url.trim().to_string();
        let url_valid = !url_trimmed.is_empty() && validate_pool_url(&url_trimmed).is_ok();
        let addr_trimmed = self.new_pool_addr.trim().to_string();
        let addr_valid = addr_trimmed.is_empty()
            || parse_address_for_network(&addr_trimmed, self.network).is_ok();
        let name_ok = !self.new_pool_name.trim().is_empty();

        let render_name_and_url = |app: &mut Self, ui: &mut Ui| {
            // 1. Pool Display Name
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Pool Display Name")
                            .font(FontId::new(12.0, font_semibold()))
                            .color(p.text_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if name_ok {
                            pill_badge(ui, p, "OK", p.success);
                        } else {
                            pill_badge(ui, p, "Required", p.warning);
                        }
                    });
                });
                ui.add(
                    egui::TextEdit::singleline(&mut app.new_pool_name)
                        .font(FontId::new(12.5, FontFamily::Proportional))
                        .hint_text("e.g. Community Pool")
                        .margin(Margin::symmetric(10, 8))
                        .desired_width(f32::INFINITY),
                );
                ui.label(
                    RichText::new("Friendly label shown in your saved pool selector.")
                        .font(FontId::new(11.0, FontFamily::Proportional))
                        .color(p.text_muted),
                );
            });

            ui.add_space(10.0);

            // 2. Pool WebSocket URL
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Pool WebSocket URL")
                            .font(FontId::new(12.0, font_semibold()))
                            .color(p.text_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if url_trimmed.is_empty() {
                            pill_badge(ui, p, "ws:// or wss://", p.text_muted);
                        } else if url_valid {
                            let is_tls = url_trimmed.starts_with("wss://");
                            pill_badge(
                                ui,
                                p,
                                if is_tls { "wss · TLS" } else { "ws · Plain" },
                                if is_tls { p.success } else { p.warning },
                            );
                        } else {
                            pill_badge(ui, p, "Invalid URL", p.danger);
                        }
                    });
                });
                ui.add(
                    egui::TextEdit::singleline(&mut app.new_pool_url)
                        .font(FontId::new(12.5, FontFamily::Monospace))
                        .hint_text("wss://pool.example.com/ws")
                        .margin(Margin::symmetric(10, 8))
                        .desired_width(f32::INFINITY),
                );
                ui.label(
                    RichText::new("Server ws:// or wss:// endpoint speaking scruple-pool-v1.")
                        .font(FontId::new(11.0, FontFamily::Proportional))
                        .color(p.text_muted),
                );
                if url_valid && is_unencrypted_remote_pool_url(&url_trimmed) {
                    ui.label(
                        RichText::new("Warning: remote ws:// traffic is unencrypted; prefer wss:// outside localhost.")
                            .font(FontId::new(11.0, font_semibold()))
                            .color(p.warning),
                    );
                }
            });
        };

        let render_worker_and_addr = |app: &mut Self, ui: &mut Ui| {
            // 3. Worker Name
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let eff_worker = if app.new_pool_worker.trim().is_empty() {
                    "desktop"
                } else {
                    app.new_pool_worker.trim()
                };
                let worker_tag = format!("@{eff_worker}");
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Worker Name (This Machine)")
                            .font(FontId::new(12.0, font_semibold()))
                            .color(p.text_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        pill_badge(ui, p, &worker_tag, p.accent);
                    });
                });
                ui.add(
                    egui::TextEdit::singleline(&mut app.new_pool_worker)
                        .font(FontId::new(12.5, FontFamily::Monospace))
                        .hint_text("desktop")
                        .margin(Margin::symmetric(10, 8))
                        .desired_width(f32::INFINITY),
                );
                ui.label(
                    RichText::new(
                        "Identifies this rig in your connected worker list (blank -> desktop).",
                    )
                    .font(FontId::new(11.0, FontFamily::Proportional))
                    .color(p.text_muted),
                );
            });

            ui.add_space(10.0);

            // 4. Payout Address Override
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Payout Address (Optional Override)")
                            .font(FontId::new(12.0, font_semibold()))
                            .color(p.text_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if addr_trimmed.is_empty() {
                            if let Some(ref wa) = active_wallet_addr {
                                pill_badge(ui, p, &format!("Wallet {}", short(wa, 6)), p.info);
                            } else {
                                pill_badge(ui, p, "Wallet Default", p.text_muted);
                            }
                        } else if addr_valid {
                            pill_badge(ui, p, "Valid Custom Addr", p.success);
                        } else {
                            pill_badge(ui, p, "Invalid Addr", p.danger);
                        }
                    });
                });
                ui.add(
                    egui::TextEdit::singleline(&mut app.new_pool_addr)
                        .font(FontId::new(12.5, FontFamily::Monospace))
                        .hint_text("Leave blank to use open wallet's receive address")
                        .margin(Margin::symmetric(10, 8))
                        .desired_width(f32::INFINITY),
                );
                ui.label(
                    RichText::new(
                        "Optional xsl1... override; leave blank to auto-credit your open wallet.",
                    )
                    .font(FontId::new(11.0, FontFamily::Proportional))
                    .color(p.text_muted),
                );
            });
        };

        let avail = ui.available_width();
        if avail >= 660.0 {
            let gap = 16.0;
            let col_w = (avail - gap) * 0.5;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| render_name_and_url(self, ui),
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| render_worker_and_addr(self, ui),
                );
            });
        } else {
            render_name_and_url(self, ui);
            ui.add_space(10.0);
            render_worker_and_addr(self, ui);
        }

        ui.add_space(10.0);
        let save_enabled = name_ok && url_valid && addr_valid;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            if action_button(
                ui,
                p,
                if is_editing {
                    "Update Pool Profile"
                } else {
                    "Save Pool Profile"
                },
                Some(Icon::Check),
                ButtonTone::Primary,
                save_enabled,
                false,
            )
            .clicked()
            {
                self.add_saved_pool();
            }
            if (!self.saved_pools.is_empty() || self.adding_pool)
                && action_button(
                    ui,
                    p,
                    "Cancel",
                    Some(Icon::Close),
                    ButtonTone::Secondary,
                    true,
                    false,
                )
                .clicked()
            {
                self.cancel_pool_editor();
            }
        });
    }

    // ------------------------------------------------------------ dedicated Solo Miner view

    pub(crate) fn tab_solo_miner(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        let is_mining = self.miner.running.load(Ordering::Relaxed);
        let is_single = self.miner.single_running.load(Ordering::Relaxed);
        let pool_active = self.miner.pool_active.load(Ordering::Relaxed);
        let is_solo_running = is_mining && !pool_active;
        let hps = self.miner.hashrate.load(Ordering::Relaxed);
        let found = self.miner.blocks_found.load(Ordering::Relaxed);
        let init_dataset = self.miner.initializing_dataset.load(Ordering::Relaxed);
        let wallet_open = self.is_wallet_open();

        let expected_hashes = target_expected_hashes(snap.target_bits).max(1.0);
        let net_hps = snap.analytics.current_implied_hashrate;
        let solo_eta = if hps > 0 {
            fmt_duration_short((expected_hashes / hps as f64).round() as u64)
        } else {
            "—".into()
        };

        egui::ScrollArea::vertical()
            .id_salt("solo_miner_scroll")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;

                // 1. SOLO HARDWARE & HASHRATE STUDIO
                card(ui, p, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), eframe::egui::Sense::hover());
                        paint_icon(
                            ui.painter(),
                            ic_r,
                            Icon::Cpu,
                            if is_solo_running || is_single {
                                p.success
                            } else {
                                p.accent
                            },
                        );
                        ui.label(
                            RichText::new("Solo Node RandomX Miner")
                                .font(FontId::new(15.0, font_bold()))
                                .color(p.text_primary),
                        );
                        pill_badge(ui, p, "Local Embedded Node", p.info);
                        if pool_active && is_mining {
                            pill_badge(ui, p, "Pool Miner Active", p.warning);
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            pill_badge(
                                ui,
                                p,
                                &format!("Found: {found}"),
                                if found > 0 { p.success } else { p.text_muted },
                            );
                            status_pill(
                                ui,
                                p,
                                &format!("{hps} H/s"),
                                if is_solo_running || is_single {
                                    p.success
                                } else {
                                    p.text_muted
                                },
                                is_solo_running || is_single,
                            );
                        });
                    });

                    ui.add_space(10.0);
                    let samples: Vec<u64> = self.hashrate_history.iter().copied().collect();
                    sparkline_chart(
                        ui,
                        p,
                        &samples,
                        if is_solo_running || is_single {
                            p.success
                        } else {
                            p.accent
                        },
                        82.0,
                    );

                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(14.0, 8.0);
                        ui.add_enabled_ui(!is_mining && !is_single, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("CPU Threads")
                                        .font(FontId::new(12.5, font_semibold()))
                                        .color(p.text_secondary),
                                );
                                ui.add(
                                    egui::Slider::new(&mut self.miner_threads, 1..=self.max_threads)
                                        .integer()
                                        .show_value(true),
                                );
                            });

                            let mut full_mem = self.miner_full_mem;
                            if segmented_control(
                                ui,
                                p,
                                &mut full_mem,
                                &[
                                    (false, "Light · 256 MB"),
                                    (true, "Full-Memory · 2 GB"),
                                ],
                            ) {
                                self.miner_full_mem = full_mem;
                            }
                        });

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if is_single {
                                if action_button(
                                    ui,
                                    p,
                                    "Cancel 1-Block Mine",
                                    Some(Icon::Close),
                                    ButtonTone::Danger,
                                    true,
                                    false,
                                )
                                .clicked()
                                {
                                    self.stop_background_miner();
                                }
                            } else if action_button(
                                ui,
                                p,
                                "Mine 1 Block",
                                Some(Icon::Cpu),
                                ButtonTone::Secondary,
                                wallet_open && !is_mining,
                                false,
                            )
                            .clicked()
                            {
                                self.miner_pool_mode = false;
                                self.mine_single_block(&snap.used_addr_hashes);
                            }

                            if is_mining {
                                if action_button(
                                    ui,
                                    p,
                                    "Stop Mining",
                                    Some(Icon::Close),
                                    ButtonTone::Danger,
                                    true,
                                    false,
                                )
                                .clicked()
                                {
                                    self.stop_background_miner();
                                }
                            } else if action_button(
                                ui,
                                p,
                                "Start Solo Mining",
                                Some(Icon::Cpu),
                                ButtonTone::Primary,
                                wallet_open && !is_single,
                                false,
                            )
                            .clicked()
                            {
                                self.miner_pool_mode = false;
                                self.start_background_miner(&snap.used_addr_hashes);
                            }
                        });
                    });

                    if init_dataset {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Initializing 2 GB RandomX dataset — hashing begins automatically…",
                            )
                            .font(FontId::new(12.0, font_semibold()))
                            .color(p.warning),
                        );
                    }
                });

                // 2. ROTATING PAYOUT TARGET
                let display_payout = self
                    .miner
                    .active_payout()
                    .map(|pay| (pay.hd_index, pay.address))
                    .or_else(|| {
                        self.next_unused_receive_preview(snap)
                            .map(|(idx, addr, _)| (idx, addr))
                    });

                card(ui, p, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                        card_eyebrow(ui, p, "Rotating Coinbase Payout Target");
                        if let Some((idx, ref addr)) = display_payout {
                            let idx_str = idx
                                .map(|i| format!("HD #{i}"))
                                .unwrap_or_else(|| "Legacy".into());
                            pill_badge(ui, p, &idx_str, p.accent);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let is_copied = self.was_just_copied(addr);
                                if small_pill_button(
                                    ui,
                                    p,
                                    if is_copied { "Copied" } else { "Copy Address" },
                                    Some(if is_copied { Icon::Check } else { Icon::Copy }),
                                    if is_copied { Some(p.success) } else { None },
                                )
                                .clicked()
                                {
                                    ui.ctx().copy_text(addr.clone());
                                    self.mark_copied(addr);
                                    self.set_ok("Active solo payout address copied.");
                                }
                            });
                        }
                    });
                    ui.add_space(8.0);
                    inset_well(ui, p, |ui| match display_payout {
                        Some((_, ref addr)) => {
                            let addr_url = explorer::address_url(addr);
                            let addr_tip =
                                explorer::explorer_tooltip("payout address", &addr_url, self.network);
                            if explorer_link(
                                ui,
                                p,
                                &short(addr, 24),
                                FontId::new(12.5, FontFamily::Monospace),
                                p.text_primary,
                                &addr_tip,
                            )
                            .clicked()
                            {
                                self.open_explorer_url(&addr_url);
                            }
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Each accepted solo block auto-labels its coinbase UTXO and rotates to your next unused even HD receive address.",
                                )
                                .font(FontId::new(11.5, FontFamily::Proportional))
                                .color(p.text_muted),
                            );
                        }
                        None => {
                            ui.label(
                                RichText::new("Select or create a wallet in the sidebar to derive a coinbase payout target.")
                                    .font(FontId::new(12.0, FontFamily::Proportional))
                                    .color(p.text_muted),
                            );
                        }
                    });
                });

                // 3. SOLO ODDS & MATURITY SNAPSHOT
                let immature_amt = snap
                    .wallet_balance
                    .map(|b| fmt_xsl_sym(b.immature))
                    .unwrap_or_else(|| format!("0.00 {TICKER}"));
                let immature_sub = format!("{} coinbase UTXO(s) maturing", snap.utxos.iter().filter(|u| !u.mature).count());
                let your_hps_val = fmt_hashrate(hps as f64);
                let net_hps_val = fmt_hashrate(net_hps);

                card(ui, p, |ui| {
                    ui.horizontal(|ui| {
                        card_eyebrow(ui, p, "Solo Expected Odds & Network Pulse");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if small_pill_button(
                                ui,
                                p,
                                "Open Chain Visualizer",
                                Some(Icon::ExternalLink),
                                Some(p.accent),
                            )
                            .clicked()
                            {
                                self.tab = Tab::Visualizer;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    metric_tile_grid(
                        ui,
                        p,
                        &[
                            MetricTile {
                                title: "Your Hashrate",
                                value: &your_hps_val,
                                subtitle: Some(if self.miner_full_mem { "Full 2 GB" } else { "Light 256 MB" }),
                                accent: if is_solo_running || is_single { p.success } else { p.text_secondary },
                            },
                            MetricTile {
                                title: "Network Hashrate",
                                value: &net_hps_val,
                                subtitle: Some("Implied LWMA"),
                                accent: p.info,
                            },
                            MetricTile {
                                title: "Est. Solo Block ETA",
                                value: &solo_eta,
                                subtitle: Some("Poisson expected"),
                                accent: p.accent,
                            },
                            MetricTile {
                                title: "Immature Rewards",
                                value: &immature_amt,
                                subtitle: Some(&immature_sub),
                                accent: p.warning,
                            },
                        ],
                        165.0,
                    );
                });

                ui.add_space(12.0);
            });
    }

    // ------------------------------------------------------------ dedicated Pool tab

    pub(crate) fn tab_pool(&mut self, ui: &mut Ui, snap: &UiSnapshot, p: &Palette) {
        let is_mining = self.miner.running.load(Ordering::Relaxed);
        let is_single = self.miner.single_running.load(Ordering::Relaxed);
        let ws_pool_active = self.miner.pool_active.load(Ordering::Relaxed);
        let ws_snap = if ws_pool_active {
            self.miner.pool_snapshot()
        } else {
            None
        };
        let wallet_open = self.is_wallet_open();
        let selected_entry = self.saved_pools.get(self.selected_pool_idx).cloned();
        let (rest_opt, rest_err) = {
            let g = self.pool_poller_state.lock().unwrap();
            (g.latest.clone(), g.last_error.clone())
        };
        let merged = merge_pool_telemetry(
            ws_snap.as_ref(),
            rest_opt.as_ref(),
            selected_entry.as_ref().map(|e| e.name.as_str()),
            selected_entry.as_ref().map(|e| e.url.as_str()),
            rest_err.as_deref(),
        );

        let expected_hashes = target_expected_hashes(snap.target_bits).max(1.0);
        let net_hps = snap.analytics.current_implied_hashrate;

        egui::ScrollArea::vertical()
            .id_salt("pool_tab_scroll")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;

                // ------------------------------------------------ CARD 1: ACTIVE POOL & MINER CONTROLS
                card(ui, p, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                        card_eyebrow(ui, p, "Pool Connection & Miner");

                        ui.add_enabled_ui(!is_mining && !is_single, |ui| {
                            let selected_label = selected_entry
                                .as_ref()
                                .map(|e| format!("{} — {}", e.name, short(&e.url, 18)))
                                .unwrap_or_else(|| "No pools saved yet".to_string());
                            egui::ComboBox::from_id_salt("pool_tab_selector")
                                .selected_text(selected_label)
                                .width(260.0)
                                .show_ui(ui, |ui| {
                                    for (idx, entry) in self.saved_pools.iter().enumerate() {
                                        let lbl =
                                            format!("{} — {}", entry.name, short(&entry.url, 20));
                                        ui.selectable_value(&mut self.selected_pool_idx, idx, lbl);
                                    }
                                });

                            if small_pill_button(
                                ui,
                                p,
                                if self.adding_pool && self.editing_pool_idx.is_none() {
                                    "Close Form"
                                } else {
                                    "+ New Pool"
                                },
                                None,
                                Some(p.accent),
                            )
                            .clicked()
                            {
                                if self.adding_pool && self.editing_pool_idx.is_none() {
                                    self.cancel_pool_editor();
                                } else {
                                    self.begin_add_pool();
                                }
                            }
                            if selected_entry.is_some()
                                && small_pill_button(
                                    ui,
                                    p,
                                    if self.adding_pool && self.editing_pool_idx.is_some() {
                                        "Close Edit"
                                    } else {
                                        "Edit"
                                    },
                                    None,
                                    None,
                                )
                                .clicked()
                            {
                                if self.adding_pool && self.editing_pool_idx.is_some() {
                                    self.cancel_pool_editor();
                                } else {
                                    self.begin_edit_selected_pool();
                                }
                            }
                            if selected_entry.is_some()
                                && small_pill_button(
                                    ui,
                                    p,
                                    "Remove",
                                    Some(Icon::Close),
                                    Some(p.danger),
                                )
                                .clicked()
                            {
                                self.remove_selected_pool();
                            }
                        });

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if merged.configured
                                && small_pill_button(
                                    ui,
                                    p,
                                    "Refresh",
                                    Some(Icon::Refresh),
                                    None,
                                )
                                .clicked()
                            {
                                self.pool_poller_wake.store(true, Ordering::Release);
                            }
                            let (badge_txt, badge_col, pulse) = if is_mining && ws_pool_active {
                                if merged.connected_ws {
                                    (format!("{} · Live · WS", merged.pool_name), p.success, true)
                                } else {
                                    (format!("{} · Connecting…", merged.pool_name), p.warning, true)
                                }
                            } else if merged.rest_ok {
                                (
                                    format!(
                                        "{} · {:.2}% fee",
                                        merged.pool_name,
                                        merged.fee_bps as f64 / 100.0
                                    ),
                                    p.info,
                                    false,
                                )
                            } else if merged.configured {
                                (format!("{} · Polling…", merged.pool_name), p.warning, false)
                            } else {
                                ("No Pool Saved".to_string(), p.text_muted, false)
                            };
                            status_pill(ui, p, &badge_txt, badge_col, pulse);
                            if ws_snap.as_ref().is_some_and(|ps| ps.plaintext_ws)
                                || selected_entry
                                    .as_ref()
                                    .is_some_and(|e| is_unencrypted_remote_pool_url(&e.url))
                            {
                                pill_badge(ui, p, "Unencrypted ws://", p.warning);
                            }
                        });
                    });

                    ui.add_space(10.0);

                    if (self.adding_pool || self.saved_pools.is_empty()) && !is_mining && !is_single
                    {
                        inset_well(ui, p, |ui| {
                            self.render_pool_profile_editor(ui, snap, p);
                        });
                        ui.add_space(10.0);
                    } else if let Some(ref entry) = selected_entry {
                        inset_well(ui, p, |ui| {
                            let worker_disp = if entry.worker.trim().is_empty() {
                                "desktop"
                            } else {
                                entry.worker.trim()
                            };
                            let addr_note = if entry.custom_address.trim().is_empty() {
                                self.miner
                                    .active_payout()
                                    .map(|pay| format!("Wallet ({})", short(&pay.address, 12)))
                                    .unwrap_or_else(|| "Open wallet default address".to_string())
                            } else {
                                format!("Custom ({})", short(entry.custom_address.trim(), 12))
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(16.0, 4.0);
                                ui.label(
                                    RichText::new(format!("Endpoint: {}", entry.url))
                                        .font(FontId::new(11.5, FontFamily::Monospace))
                                        .color(p.text_secondary),
                                );
                                ui.label(
                                    RichText::new(format!("Worker: @{worker_disp}"))
                                        .font(FontId::new(11.5, FontFamily::Monospace))
                                        .color(p.accent),
                                );
                                ui.label(
                                    RichText::new(format!("Payout: {addr_note}"))
                                        .font(FontId::new(11.5, FontFamily::Monospace))
                                        .color(p.text_muted),
                                );
                            });
                        });
                        ui.add_space(10.0);
                    }

                    // Quick Pool Mining controls row
                    let can_start_pool = selected_entry
                        .as_ref()
                        .is_some_and(|e| wallet_open || !e.custom_address.trim().is_empty());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(12.0, 8.0);
                        ui.add_enabled_ui(!is_mining && !is_single, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("CPU Threads")
                                        .font(FontId::new(12.0, font_semibold()))
                                        .color(p.text_secondary),
                                );
                                ui.add(
                                    egui::Slider::new(&mut self.miner_threads, 1..=self.max_threads)
                                        .integer()
                                        .show_value(true),
                                );
                            });
                            let mut full_mem = self.miner_full_mem;
                            if segmented_control(
                                ui,
                                p,
                                &mut full_mem,
                                &[
                                    (false, "Light · 256 MB"),
                                    (true, "Full-Mem · 2 GB"),
                                ],
                            ) {
                                self.miner_full_mem = full_mem;
                            }
                        });

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if is_mining && ws_pool_active {
                                if action_button(
                                    ui,
                                    p,
                                    "Stop Pool Mining",
                                    Some(Icon::Close),
                                    ButtonTone::Danger,
                                    true,
                                    false,
                                )
                                .clicked()
                                {
                                    self.stop_background_miner();
                                }
                            } else if action_button(
                                ui,
                                p,
                                "Start Pool Mining",
                                Some(Icon::Cpu),
                                ButtonTone::Primary,
                                can_start_pool && !is_mining && !is_single,
                                false,
                            )
                            .clicked()
                            {
                                self.miner_pool_mode = true;
                                self.start_pool_miner();
                            }
                        });
                    });

                    if let Some(ref err) = merged.last_error {
                        if !merged.rest_ok && merged.configured {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!("Pool REST poll note: {err}"))
                                    .font(FontId::new(11.5, FontFamily::Monospace))
                                    .color(p.warning),
                            );
                        }
                    }
                });

                // ------------------------------------------------ CARD 2: YOUR ACCOUNT & PAYOUT THRESHOLD
                let min_pay = merged.min_payout_grains.max(10_000_000);
                let min_pay_pct =
                    ((merged.pending_grains as f64 / min_pay as f64) * 100.0).clamp(0.0, 100.0);
                let pending_val = format!("{} {TICKER}", fmt_xsl(merged.pending_grains));
                let pending_sub = format!("{min_pay_pct:.0}% of {} {TICKER} min", fmt_xsl(min_pay));

                let paid_val = format!("{} {TICKER}", fmt_xsl(merged.paid_grains));
                let paid_sub = if merged.estimated_pplns_share_pct > 0.0
                    || merged.estimated_next_block_grains > 0
                {
                    format!(
                        "Next blk est ~{} {TICKER} ({:.1}%)",
                        fmt_xsl(merged.estimated_next_block_grains),
                        merged.estimated_pplns_share_pct
                    )
                } else {
                    format!(
                        "Pool total paid: {} {TICKER}",
                        fmt_xsl(merged.total_paid_grains)
                    )
                };

                let shares_val = format!("{} ok / {} rej", merged.accepted_shares, merged.rejected_shares);
                let shares_sub = if merged.best_difficulty > 0 {
                    format!("Best roll 1-in-{}", fmt_compact_num(merged.best_difficulty as f64))
                } else {
                    format!("Round {} shares", merged.round_shares)
                };

                let pool_hps_val = fmt_hashrate(merged.pool_hps as f64);
                let pool_hps_sub = if merged.pool_hps_1h > 0 {
                    format!(
                        "1h avg {} · {}w · {} miners",
                        fmt_hashrate(merged.pool_hps_1h as f64),
                        merged.active_workers,
                        merged.unique_miners
                    )
                } else {
                    format!("{} worker(s) · {} miner(s)", merged.active_workers, merged.unique_miners)
                };

                card(ui, p, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        card_eyebrow(ui, p, "Your Pool Account & Batch Payout Progress");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            pill_badge(
                                ui,
                                p,
                                &format!(
                                    "{} / {} blocks confirmed",
                                    merged.blocks_confirmed, merged.blocks_found
                                ),
                                p.success,
                            );
                        });
                    });
                    ui.add_space(10.0);

                    metric_tile_grid(
                        ui,
                        p,
                        &[
                            MetricTile {
                                title: "Pending Balance",
                                value: &pending_val,
                                subtitle: Some(&pending_sub),
                                accent: p.accent,
                            },
                            MetricTile {
                                title: "Paid Out",
                                value: &paid_val,
                                subtitle: Some(&paid_sub),
                                accent: p.success,
                            },
                            MetricTile {
                                title: "Your Shares",
                                value: &shares_val,
                                subtitle: Some(&shares_sub),
                                accent: p.info,
                            },
                            MetricTile {
                                title: "Pool Hashrate",
                                value: &pool_hps_val,
                                subtitle: Some(&pool_hps_sub),
                                accent: p.accent,
                            },
                        ],
                        170.0,
                    );

                    ui.add_space(10.0);
                    inset_well(ui, p, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Minimum Batch Payout Progress")
                                    .font(FontId::new(11.5, font_semibold()))
                                    .color(p.text_secondary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} / {} {TICKER} ({min_pay_pct:.1}%)",
                                        fmt_xsl(merged.pending_grains),
                                        fmt_xsl(min_pay)
                                    ))
                                    .font(FontId::new(11.5, FontFamily::Monospace))
                                    .color(if min_pay_pct >= 100.0 {
                                        p.success
                                    } else {
                                        p.accent
                                    }),
                                );
                            });
                        });
                        ui.add_space(5.0);
                        progress_bar(
                            ui,
                            p,
                            (min_pay_pct / 100.0) as f32,
                            if min_pay_pct >= 100.0 {
                                p.success
                            } else {
                                p.accent
                            },
                            7.0,
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "Balances below the pool's minimum payout stay credited in Pending and automatically roll into future batch payouts once your address reaches the threshold.",
                            )
                            .font(FontId::new(11.0, FontFamily::Proportional))
                            .color(p.text_muted),
                        );
                    });
                });

                // ------------------------------------------------ CARD 3: YOUR CONNECTED WORKERS
                self.render_my_pool_workers_card(
                    ui,
                    p,
                    selected_entry.as_ref().map(|e| e.worker.as_str()),
                    ws_snap.as_ref(),
                    rest_opt.as_ref(),
                    is_mining && ws_pool_active,
                );

                // ------------------------------------------------ CARD 4: SUB-TABBED POOL TELEMETRY
                card(ui, p, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        card_eyebrow(ui, p, "Pool Telemetry & Ledger");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            segmented_control(
                                ui,
                                p,
                                &mut self.pool_sub_tab,
                                &[
                                    (PoolSubTab::RoundAndHistory, "Round & Hashrate"),
                                    (PoolSubTab::FleetAndScores, "Fleet & High Scores"),
                                    (PoolSubTab::BlocksAndPayouts, "Blocks & Payouts"),
                                ],
                            );
                        });
                    });
                    ui.add_space(10.0);

                    match self.pool_sub_tab {
                        PoolSubTab::RoundAndHistory => {
                            self.render_pool_round_and_history(
                                ui,
                                p,
                                expected_hashes,
                                net_hps,
                                &merged,
                                rest_opt.as_ref(),
                            );
                        }
                        PoolSubTab::FleetAndScores => {
                            render_pool_fleet_and_scores(ui, p, rest_opt.as_ref());
                        }
                        PoolSubTab::BlocksAndPayouts => {
                            let mut open_url: Option<String> = None;
                            render_pool_blocks_and_payouts(
                                ui,
                                p,
                                self.network,
                                rest_opt.as_ref(),
                                &mut open_url,
                            );
                            if let Some(url) = open_url {
                                self.open_explorer_url(&url);
                            }
                        }
                    }
                });

                ui.add_space(8.0);
            });
    }

    fn render_my_pool_workers_card(
        &self,
        ui: &mut Ui,
        p: &Palette,
        selected_worker: Option<&str>,
        ws_snap: Option<&scruple::pool::PoolStatusSnapshot>,
        rest: Option<&PoolRestOverview>,
        mining_ws: bool,
    ) {
        let local_worker_name = selected_worker
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("desktop");

        let mut rows: Vec<(PoolWorkerSummary, bool)> = rest
            .map(|r| {
                r.miner_workers
                    .iter()
                    .cloned()
                    .map(|w| {
                        let is_local = mining_ws && w.worker_name == local_worker_name;
                        (w, is_local)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        // Surface this machine's active WS worker immediately before the 6s REST poll finishes.
        if mining_ws && !rows.iter().any(|(_, is_local)| *is_local) {
            let local_hps = self.miner.hashrate.load(Ordering::Relaxed);
            if let Some(ws) = ws_snap {
                rows.insert(
                    0,
                    (
                        PoolWorkerSummary {
                            worker_id: String::new(),
                            address_short: String::new(),
                            worker_name: local_worker_name.to_owned(),
                            agent: "scruple-gui".to_owned(),
                            reported_hps: local_hps,
                            share_difficulty: ws.share_difficulty,
                            best_difficulty: ws.best_difficulty,
                            connected_secs: 0,
                        },
                        true,
                    ),
                );
            }
        }

        card(ui, p, |ui| {
            ui.horizontal_wrapped(|ui| {
                card_eyebrow(ui, p, "Your Connected Workers");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    pill_badge(
                        ui,
                        p,
                        &format!("{} active", rows.len()),
                        if rows.is_empty() {
                            p.text_muted
                        } else {
                            p.success
                        },
                    );
                });
            });
            ui.add_space(8.0);

            if rows.is_empty() {
                ui.label(
                    RichText::new(
                        "No live workers found for your payout address yet. Click Start Pool Mining above or connect another rig pointing to the same payout address to see worker names and VarDiff here.",
                    )
                    .font(FontId::new(12.0, FontFamily::Proportional))
                    .color(p.text_muted),
                );
                return;
            }

            let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(460.0);
            let show_uptime = inner_w >= 540.0;
            let specs: Vec<(ColSpec, Align)> = if show_uptime {
                vec![
                    (ColSpec::Flex(1.0, 140.0), Align::LEFT),
                    (ColSpec::Fixed(116.0), Align::LEFT),
                    (ColSpec::Fixed(92.0), Align::RIGHT),
                    (ColSpec::Fixed(78.0), Align::RIGHT),
                    (ColSpec::Fixed(96.0), Align::RIGHT),
                    (ColSpec::Fixed(72.0), Align::RIGHT),
                ]
            } else {
                vec![
                    (ColSpec::Flex(1.0, 140.0), Align::LEFT),
                    (ColSpec::Fixed(116.0), Align::LEFT),
                    (ColSpec::Fixed(92.0), Align::RIGHT),
                    (ColSpec::Fixed(78.0), Align::RIGHT),
                    (ColSpec::Fixed(96.0), Align::RIGHT),
                ]
            };
            let (tracks, row_w) = resolve_tracks(inner_w, LEDGER_COL_GAP, &specs);
            if show_uptime {
                render_locked_header(
                    ui,
                    p,
                    &tracks,
                    &[
                        "Worker Name",
                        "Client",
                        "Hashrate",
                        "VarDiff",
                        "Best Roll",
                        "Uptime",
                    ],
                    row_w,
                );
            } else {
                render_locked_header(
                    ui,
                    p,
                    &tracks,
                    &["Worker Name", "Client", "Hashrate", "VarDiff", "Best Roll"],
                    row_w,
                );
            }

            for (w, is_local) in rows.iter() {
                let wname = if w.worker_name.trim().is_empty() {
                    "default"
                } else {
                    w.worker_name.as_str()
                };
                let agent_txt = if w.agent.trim().is_empty() {
                    "scruple"
                } else {
                    w.agent.as_str()
                };
                render_locked_row(
                    ui,
                    p,
                    36.0,
                    row_w,
                    false,
                    false,
                    &tracks,
                    |col, ui, _| match col {
                        0 => {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(
                                    RichText::new(wname)
                                        .font(FontId::new(12.5, font_bold()))
                                        .color(p.text_primary),
                                );
                                if *is_local {
                                    pill_badge(ui, p, "This PC", p.accent);
                                }
                            });
                        }
                        1 => {
                            ui.label(
                                RichText::new(agent_txt)
                                    .font(FontId::new(11.5, FontFamily::Monospace))
                                    .color(p.text_secondary),
                            );
                        }
                        2 => {
                            ui.label(
                                RichText::new(fmt_hashrate(w.reported_hps as f64))
                                    .font(FontId::new(12.0, FontFamily::Monospace))
                                    .color(p.success),
                            );
                        }
                        3 => {
                            ui.label(
                                RichText::new(fmt_compact_num(w.share_difficulty.max(1) as f64))
                                    .font(FontId::new(12.0, FontFamily::Monospace))
                                    .color(p.info),
                            );
                        }
                        4 => {
                            ui.label(
                                RichText::new(if w.best_difficulty > 0 {
                                    format!("1-in-{}", fmt_compact_num(w.best_difficulty as f64))
                                } else {
                                    "—".to_owned()
                                })
                                .font(FontId::new(12.0, FontFamily::Monospace))
                                .color(p.accent),
                            );
                        }
                        _ => {
                            ui.label(
                                RichText::new(if w.connected_secs > 0 {
                                    fmt_duration_short(w.connected_secs)
                                } else {
                                    "live".to_owned()
                                })
                                .font(FontId::new(11.5, FontFamily::Monospace))
                                .color(p.text_muted),
                            );
                        }
                    },
                );
            }
        });
    }

    fn render_pool_round_and_history(
        &self,
        ui: &mut Ui,
        p: &Palette,
        expected_hashes: f64,
        net_hps: f64,
        merged: &MergedPoolTelemetry,
        rest: Option<&PoolRestOverview>,
    ) {
        let effort = rest.map(|r| r.current_effort_pct).unwrap_or(0.0);
        let round_sh = rest
            .map(|r| {
                if r.pool_round_shares > 0 {
                    r.pool_round_shares
                } else {
                    r.round_shares
                }
            })
            .unwrap_or(merged.round_shares);
        let eta_secs = rest
            .map(|r| r.expected_block_eta_secs)
            .filter(|&v| v > 0)
            .or_else(|| {
                if merged.pool_hps > 0 {
                    Some((expected_hashes / merged.pool_hps as f64).round() as u64)
                } else {
                    None
                }
            });
        let net_share = rest
            .map(|r| r.pool_network_share_pct)
            .filter(|&v| v > 0.0)
            .unwrap_or_else(|| {
                if net_hps > 0.0 && merged.pool_hps > 0 {
                    (merged.pool_hps as f64 / net_hps) * 100.0
                } else {
                    0.0
                }
            });

        inset_well(ui, p, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(14.0, 4.0);
                ui.label(
                    RichText::new(format!("PPLNS Round Effort: {effort:.1}%"))
                        .font(FontId::new(12.5, font_bold()))
                        .color(if effort > 150.0 { p.warning } else { p.accent }),
                );
                ui.label(
                    RichText::new(format!(
                        "Block ETA: {}",
                        eta_secs
                            .map(fmt_duration_short)
                            .unwrap_or_else(|| "—".into())
                    ))
                    .font(FontId::new(12.0, FontFamily::Monospace))
                    .color(p.text_primary),
                );
                ui.label(
                    RichText::new(format!("Pool Net Share: {net_share:.2}%"))
                        .font(FontId::new(12.0, FontFamily::Monospace))
                        .color(p.info),
                );
                ui.label(
                    RichText::new(format!("{round_sh} round shares"))
                        .font(FontId::new(12.0, FontFamily::Monospace))
                        .color(p.text_muted),
                );
            });
            ui.add_space(6.0);
            progress_bar(
                ui,
                p,
                (effort / 100.0).clamp(0.0, 1.0) as f32,
                if effort > 150.0 { p.warning } else { p.accent },
                8.0,
            );
        });

        ui.add_space(10.0);

        let server_samples: Vec<u64> = rest
            .map(|r| {
                r.hashrate_history
                    .iter()
                    .map(|pt| pt.hashrate_hps)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let chart_samples: Vec<u64> = if server_samples.len() >= 2 {
            server_samples
        } else {
            self.pool_hashrate_history.iter().copied().collect()
        };

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Pool Hashrate Trend")
                    .font(FontId::new(12.0, font_semibold()))
                    .color(p.text_secondary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} · {} sample(s)",
                        fmt_hashrate(merged.pool_hps as f64),
                        chart_samples.len()
                    ))
                    .font(FontId::new(11.5, FontFamily::Monospace))
                    .color(p.accent),
                );
            });
        });
        ui.add_space(4.0);
        sparkline_chart(ui, p, &chart_samples, p.accent, 96.0);
    }
}

fn render_pool_fleet_and_scores(ui: &mut Ui, p: &Palette, rest: Option<&PoolRestOverview>) {
    let agents = rest.map(|r| r.client_agents.as_slice()).unwrap_or(&[]);
    let scores = rest.map(|r| r.high_scores.as_slice()).unwrap_or(&[]);

    let draw_agents = |ui: &mut Ui| {
        inset_well(ui, p, |ui| {
            card_eyebrow(ui, p, "Connected Client Fleet");
            ui.add_space(6.0);
            if agents.is_empty() {
                ui.label(
                    RichText::new("No client agent summary reported yet.")
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .color(p.text_muted),
                );
                return;
            }
            for a in agents.iter().take(10) {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if a.agent.is_empty() {
                            "scruple"
                        } else {
                            &a.agent
                        })
                        .font(FontId::new(11.5, font_semibold()))
                        .color(p.text_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{}w · {} · Best {}",
                                a.workers,
                                fmt_hashrate(a.hashrate_hps as f64),
                                fmt_compact_num(a.best_difficulty as f64)
                            ))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(p.text_secondary),
                        );
                    });
                });
                ui.add_space(3.0);
            }
        });
    };

    let draw_scores = |ui: &mut Ui| {
        inset_well(ui, p, |ui| {
            card_eyebrow(ui, p, "Anonymous Best Roll High Scores");
            ui.add_space(6.0);
            if scores.is_empty() {
                ui.label(
                    RichText::new("No high-score shares recorded yet.")
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .color(p.text_muted),
                );
                return;
            }
            let now = now_unix_secs();
            for s in scores.iter().take(10) {
                let age = if s.timestamp > 0 {
                    format!(
                        "{} ago",
                        fmt_duration_short(now.saturating_sub(s.timestamp))
                    )
                } else {
                    "—".into()
                };
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "#{} · 1-in-{}",
                            s.rank,
                            fmt_compact_num(s.best_difficulty as f64)
                        ))
                        .font(FontId::new(11.5, font_semibold()))
                        .color(p.accent),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} · {age}", s.agent))
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(p.text_muted),
                        );
                    });
                });
                ui.add_space(3.0);
            }
        });
    };

    if ui.available_width() >= 680.0 {
        ui.columns(2, |cols| {
            draw_agents(&mut cols[0]);
            draw_scores(&mut cols[1]);
        });
    } else {
        draw_agents(ui);
        ui.add_space(10.0);
        draw_scores(ui);
    }
}

fn render_pool_blocks_and_payouts(
    ui: &mut Ui,
    p: &Palette,
    network: scruple::params::Network,
    rest: Option<&PoolRestOverview>,
    open_url: &mut Option<String>,
) {
    let blocks = rest.map(|r| r.recent_blocks.as_slice()).unwrap_or(&[]);
    let payouts = rest.map(|r| r.recent_payouts.as_slice()).unwrap_or(&[]);

    let draw_blocks = |ui: &mut Ui, open_url: &mut Option<String>| {
        inset_well(ui, p, |ui| {
            card_eyebrow(ui, p, "Recent Pool Blocks");
            ui.add_space(6.0);
            if blocks.is_empty() {
                ui.label(
                    RichText::new("No blocks recorded by this pool yet.")
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .color(p.text_muted),
                );
                return;
            }
            let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(260.0);
            let (tracks, total_w) = resolve_tracks(
                inner_w,
                LEDGER_COL_GAP,
                &[
                    (ColSpec::Fixed(86.0), Align::LEFT),
                    (ColSpec::Flex(1.0, 90.0), Align::LEFT),
                    (ColSpec::Fixed(146.0), Align::RIGHT),
                ],
            );
            render_locked_header(ui, p, &tracks, &["Block", "Status", "Reward"], total_w);
            for b in blocks.iter().take(10) {
                let status_col = match b.status.as_str() {
                    "confirmed" => p.success,
                    "orphaned" => p.danger,
                    _ => p.warning,
                };
                let b_url = explorer::block_height_url(b.height);
                let tip = explorer::explorer_tooltip("block", &b_url, network);
                render_locked_row(
                    ui,
                    p,
                    44.0,
                    total_w,
                    false,
                    false,
                    &tracks,
                    |col_idx, ui, _cell_rect| match col_idx {
                        0 => {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            if explorer_link(
                                ui,
                                p,
                                &format!("#{}", b.height),
                                FontId::new(12.0, FontFamily::Monospace),
                                p.accent,
                                &tip,
                            )
                            .clicked()
                            {
                                *open_url = Some(b_url.clone());
                            }
                            if b.effort_pct > 0.0 {
                                ui.label(
                                    RichText::new(format!("{:.0}% effort", b.effort_pct))
                                        .font(FontId::new(10.0, FontFamily::Monospace))
                                        .color(p.text_muted),
                                );
                            }
                        }
                        1 => {
                            if b.status == "confirmed" {
                                ui.label(
                                    RichText::new("Confirmed")
                                        .font(FontId::new(11.5, FontFamily::Proportional))
                                        .color(p.text_secondary),
                                );
                            } else {
                                pill_badge(ui, p, &b.status, status_col);
                            }
                        }
                        _ => {
                            tabular_xsl_label(ui, p, b.reward_grains, None, p.text_primary, 12.0);
                        }
                    },
                );
            }
        });
    };

    let draw_payouts = |ui: &mut Ui, open_url: &mut Option<String>| {
        inset_well(ui, p, |ui| {
            card_eyebrow(ui, p, "Recent Batch Payouts");
            ui.add_space(6.0);
            if payouts.is_empty() {
                ui.label(
                    RichText::new("No batch payouts broadcast yet.")
                        .font(FontId::new(12.0, FontFamily::Proportional))
                        .color(p.text_muted),
                );
                return;
            }
            let inner_w = (ui.available_width() - LEDGER_PAD_X * 2.0 - 4.0).max(260.0);
            let (tracks, total_w) = resolve_tracks(
                inner_w,
                LEDGER_COL_GAP,
                &[
                    (ColSpec::Flex(1.0, 120.0), Align::LEFT),
                    (ColSpec::Fixed(72.0), Align::LEFT),
                    (ColSpec::Fixed(148.0), Align::RIGHT),
                ],
            );
            render_locked_header(ui, p, &tracks, &["TxID", "Recips", "Sent"], total_w);
            for py in payouts.iter().take(10) {
                let t_url = explorer::tx_url(&py.txid_hex);
                let tip = explorer::explorer_tooltip("payout transaction", &t_url, network);
                render_locked_row(
                    ui,
                    p,
                    44.0,
                    total_w,
                    false,
                    false,
                    &tracks,
                    |col_idx, ui, _cell_rect| match col_idx {
                        0 => {
                            if explorer_link(
                                ui,
                                p,
                                &short(&py.txid_hex, 8),
                                FontId::new(11.5, FontFamily::Monospace),
                                p.accent,
                                &tip,
                            )
                            .clicked()
                            {
                                *open_url = Some(t_url.clone());
                            }
                        }
                        1 => {
                            ui.label(
                                RichText::new(format!("{}", py.recipient_count))
                                    .font(FontId::new(12.0, FontFamily::Monospace))
                                    .color(p.text_secondary),
                            );
                        }
                        _ => {
                            tabular_xsl_label(ui, p, py.total_grains, None, p.success, 12.0);
                        }
                    },
                );
            }
        });
    };

    if ui.available_width() >= 680.0 {
        ui.columns(2, |cols| {
            draw_blocks(&mut cols[0], open_url);
            draw_payouts(&mut cols[1], open_url);
        });
    } else {
        draw_blocks(ui, open_url);
        ui.add_space(10.0);
        draw_payouts(ui, open_url);
    }
}
