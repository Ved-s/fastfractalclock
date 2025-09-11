use std::{
    f32::consts::TAU,
    ops::{Deref, DerefMut},
    ptr::NonNull,
    sync::Arc,
};

use arrayvec::ArrayVec;
use eframe::{
    egui::{
        self, Align, CentralPanel, Checkbox, Color32, ComboBox, DragValue, FontSelection, Frame,
        Grid, Id, LayerId, Layout, PaintCallback, Rect, Response, Rgba, ScrollArea, Sense, Shape,
        SidePanel, Slider, SliderClamping, Stroke, StrokeKind, TextWrapMode, Ui, UiBuilder,
        ViewportBuilder, ViewportClass, ViewportCommand, ViewportId, Widget, WidgetText,
        WindowLevel, pos2, remap, remap_clamp, vec2,
    },
    egui_glow,
    epaint::{PathShape, PathStroke},
};
use glow::HasContext;
use parking_lot::{Mutex, RwLock};
use raw_window_handle::{
    HasDisplayHandle, HasRawDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use serde::{Deserialize, Serialize};

const CARGO_PKG_NAME: &str = std::env!("CARGO_PKG_NAME");

fn main() -> eframe::Result {
    #[cfg(unix)]
    {
        fn sigusr1_handler(_signal: libc::c_int) {
            *OPEN_SETTINGS_POPOUT.lock() = true;
        }
        let handler = sigusr1_handler as *const fn(libc::c_int);
        unsafe {
            libc::signal(libc::SIGUSR1, handler as libc::sighandler_t);
        }
    }

    let opts = eframe::NativeOptions {
        vsync: true,
        viewport: eframe::egui::ViewportBuilder::default().with_transparent(true),
        ..Default::default()
    };

    eframe::run_native(
        CARGO_PKG_NAME,
        opts,
        Box::new(|cc| {
            App::create(cc)
                .map(|a| Box::new(a) as _)
                .map_err(|e| Box::new(e) as _)
        }),
    )
}

#[derive(Debug, thiserror::Error)]
enum AppCreationError {
    #[error("Started in a non-OpenGL context")]
    NoOpenGL,

    #[error("Creating renderer")]
    ClockRenderer(#[from] ClockRendererCreationError),
}

static OPEN_SETTINGS_POPOUT: Mutex<bool> = Mutex::new(false);

#[derive(Clone, Copy)]
enum WindowLoweringState {
    NotLowered,
    LoweringStep1,
    Lowered,
}

struct App {
    _clock: Arc<Mutex<ClockRenderer>>, // I may need this later...
    settings: Arc<RwLock<AppSettings>>,
    settings_viewport_id: ViewportId,
    settings_last_embedded_rect: Option<Rect>,
    window_lowering: WindowLoweringState,
    render_callback: Arc<egui_glow::CallbackFn>,
}

#[derive(Serialize, Deserialize)]
struct AppSettings {
    background: Rgba,
    hands: ArrayVec<ClockHand, MAX_HAND_COUNT>,
    hand_angle_offset: f32,

    #[serde(default)]
    settings_popout: bool,

    #[serde(default)]
    settings_popout_open: bool,

    #[serde(default)]
    maximized_bottom_most: bool,

    scale: f32,
    clock: ClockRendererSettings,
}

impl App {
    fn create(cc: &eframe::CreationContext<'_>) -> Result<Self, AppCreationError> {
        let gl = cc.gl.as_ref().ok_or(AppCreationError::NoOpenGL)?;

        let clock = Arc::new(Mutex::new(ClockRenderer::create(gl)?));

        let settings = cc
            .storage
            .and_then(|s| s.get_string("settings"))
            .and_then(|s| ron::from_str(&s).ok())
            .unwrap_or_else(|| AppSettings {
                hand_angle_offset: 0.0,
                scale: 1.0,
                hands: ArrayVec::from_iter([
                    ClockHand {
                        ty: ClockHandType::Second,
                        angle_offset: 0.0,
                        length: 0.46,
                        color: Rgba::from_rgb(1.0, 0.7290137, 0.38345528),
                    },
                    ClockHand {
                        ty: ClockHandType::Minute,
                        angle_offset: 0.0,
                        length: 0.4,
                        color: Rgba::from_rgb(0.9348432, 0.054940455, 0.0),
                    },
                    ClockHand {
                        ty: ClockHandType::Hour12,
                        angle_offset: 0.0,
                        length: 0.35,
                        color: Rgba::from_rgb(1.0, 0.37532473, 0.0),
                    },
                ]),
                settings_popout: false,
                maximized_bottom_most: false,
                settings_popout_open: true,
                background: Rgba::BLACK,
                clock: ClockRendererSettings {
                    center_color: [1.0, 1.0, 1.0, 1.0],
                    length_slope: -5.3,
                    length_start: 1.0,
                    length_finish: 0.02,
                    alpha_slope: 10.5,
                    alpha_start: 0.0,
                    alpha_finish: 1.0,
                    color_slope: -9.7,
                    color_start: 0.0,
                    color_finish: 0.78,
                    iterations: 10,
                },
            });

        let clock_settings = Arc::new(RwLock::new(settings));

        let clock_clone = clock.clone();
        let clock_settings_clone = clock_settings.clone();

        let hand_buf = Mutex::new(Vec::new());

        let render_callback = Arc::new(eframe::egui_glow::CallbackFn::new(move |info, painter| {
            let woh = info.viewport.width() / info.viewport.height();
            let settings = clock_settings_clone.read();

            let mut time_sec_opt = None;

            let mut time_sec = || -> f64 {
                if let Some(sec) = time_sec_opt {
                    return sec;
                }

                let time = chrono::Local::now();
                let time_sec =
                    time.timestamp() as f64 + time.timestamp_subsec_micros() as f64 / 1_000_000.0;

                time_sec_opt = Some(time_sec);
                time_sec
            };

            let mut new_buf = Vec::new();

            let mut hand_buf_lock = hand_buf.try_lock();
            let hand_buf = hand_buf_lock.as_deref_mut().unwrap_or(&mut new_buf);

            hand_buf.clear();
            hand_buf.extend(settings.hands.iter().map(|h| {
                let angle = match &h.ty {
                    ClockHandType::Fixed => 0.0,
                    ClockHandType::Second => (time_sec() % 60.0 / 60.0) as f32 * TAU,
                    ClockHandType::Minute => (time_sec() / 60.0 % 60.0 / 60.0) as f32 * TAU,
                    ClockHandType::Hour12 => (time_sec() / 3600.0 % 12.0 / 12.0) as f32 * TAU,
                    ClockHandType::Hour24 => (time_sec() / 3600.0 % 24.0 / 24.0) as f32 * TAU,
                    ClockHandType::ManualTime { interval_sec } => {
                        (time_sec() / interval_sec).fract() as f32 * TAU
                    }
                };

                let color = h.color.to_array();
                let color = [
                    ecolor::gamma_from_linear(color[0]),
                    ecolor::gamma_from_linear(color[1]),
                    ecolor::gamma_from_linear(color[2]),
                    color[3],
                ];

                ClockHandData {
                    angle: angle + h.angle_offset + settings.hand_angle_offset,
                    length: h.length,
                    color: Vec4(color),
                }
            }));

            clock_clone
                .lock()
                .render(painter.gl(), &settings.clock, hand_buf, settings.scale, woh);
        }));

        Ok(Self {
            _clock: clock,
            settings: clock_settings,
            settings_last_embedded_rect: None,
            settings_viewport_id: ViewportId::from_hash_of("settings_vp"),
            window_lowering: WindowLoweringState::NotLowered,
            render_callback,
        })
    }

    fn settings_ui(settings: &mut AppSettings, ui: &mut Ui) {
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_width(f32::INFINITY)
            .show(ui, |ui| {
                let verts = 1
                    + (1..=settings.clock.iterations)
                        .map(|r| settings.hands.len().pow(r as u32))
                        .sum::<usize>();

                let max_outputs = settings.hands.len().pow(settings.clock.iterations as u32);

                let hands_buffer_size = size_of::<ClockHandData>() * MAX_HAND_COUNT;
                let io_buffers_size = size_of::<ClockHandFractData>() * max_outputs * 2;
                let verts_buffer_size = size_of::<Vertex>() * verts;
                let index_buffer_size = size_of::<[u32; 2]>() * (verts - 1);

                let total_buffers_size =
                    hands_buffer_size + io_buffers_size + verts_buffer_size + index_buffer_size;

                let total_buffers_size_mb = total_buffers_size as f32 / (1024.0 * 1024.0);

                ui.label(format!("vertices: {verts}"));
                ui.label(format!("vram: ~{total_buffers_size_mb:.02}mb"));

                Grid::new("settings_grid").num_columns(2).show(ui, |ui| {
                    ui.label("Iterations");
                    DragValue::new(&mut settings.clock.iterations)
                        .range(0..=usize::MAX)
                        .speed(0.1)
                        .ui(ui);
                    ui.end_row();

                    ui.label("Background");

                    eframe::egui::widgets::color_picker::color_edit_button_rgba(
                        ui,
                        &mut settings.background,
                        eframe::egui::color_picker::Alpha::OnlyBlend,
                    );
                    ui.end_row();

                    ui.label("Center color");

                    let center_color = settings.clock.center_color;
                    let mut center_color = [
                        ecolor::linear_from_gamma(center_color[0]),
                        ecolor::linear_from_gamma(center_color[1]),
                        ecolor::linear_from_gamma(center_color[2]),
                        center_color[3],
                    ];

                    ui.color_edit_button_rgba_unmultiplied(&mut center_color);
                    let center_color = [
                        ecolor::gamma_from_linear(center_color[0]),
                        ecolor::gamma_from_linear(center_color[1]),
                        ecolor::gamma_from_linear(center_color[2]),
                        center_color[3],
                    ];
                    settings.clock.center_color = center_color;

                    ui.end_row();

                    ui.label("Angle offset");
                    ui.drag_angle_tau(&mut settings.hand_angle_offset);
                    ui.end_row();

                    ui.label("Scale");
                    Slider::new(&mut settings.scale, 0.0..=2.0)
                        .clamping(SliderClamping::Never)
                        .ui(ui);
                    ui.end_row();

                    if !ui.ctx().embed_viewports() {
                        ui.label("Pop-out settings");
                        ui.add_enabled(
                            !settings.settings_popout || !settings.maximized_bottom_most,
                            Checkbox::new(&mut settings.settings_popout, ""),
                        );
                        ui.end_row();

                        ui.label("Bring to background");
                        ui.add_enabled(
                            settings.settings_popout,
                            Checkbox::new(&mut settings.maximized_bottom_most, ""),
                        );
                        ui.end_row();
                    }
                });

                #[cfg(unix)]
                if !ui.ctx().embed_viewports() {
                    ui.horizontal_wrapped(|ui| {
                        ui.style_mut().spacing.item_spacing = vec2(0.0, 0.0);
                        use eframe::egui::{FontId, RichText, TextStyle};

                        let small = TextStyle::Small.resolve(ui.style());
                        let small_mono = FontId::new(small.size, egui::FontFamily::Monospace);

                        ui.label(RichText::new("Note: send ").font(small.clone()));
                        ui.label(RichText::new("SIGUSR1").code().font(small_mono.clone()));
                        ui.label(
                            RichText::new(
                                " (10) to the process to open the settings menu when it's closed",
                            )
                            .font(small.clone()),
                        );
                        ui.label(RichText::new("\nFor example, with ").font(small));
                        ui.label(
                            RichText::new(format!("killall -10 {}", unix_process_name()))
                                .code()
                                .font(small_mono),
                        );
                    });
                }

                ui.horizontal_wrapped(|ui| {
                    let iterations = settings.clock.iterations;
                    let length_slope = settings.clock.length_slope;
                    let length_start = settings.clock.length_start;
                    let length_finish = settings.clock.length_finish;

                    let length_iter = (0..iterations).map(|i| {
                        let t = if iterations <= 1 {
                            0.0
                        } else {
                            i as f32 / (iterations - 1) as f32
                        };
                        blender(length_slope, length_start, length_finish, t)
                    });

                    let total_length = length_iter.clone().sum::<f32>();

                    let mut acc = 0.0;

                    let mut t_iter = length_iter
                        .clone()
                        .map(|l| {
                            let res = acc / total_length;
                            acc += l;
                            res
                        })
                        .chain(Some(1.0));

                    blender_curve_plot(
                        ui,
                        "length_plot".into(),
                        "Length slope".into(),
                        "Shorter".into(),
                        "Longer".into(),
                        &mut settings.clock.length_slope,
                        &mut settings.clock.length_start,
                        &mut settings.clock.length_finish,
                        &mut t_iter,
                    );

                    ui.add_space(10.0);

                    acc = 0.0;

                    let mut t_iter = length_iter
                        .clone()
                        .map(|l| {
                            let res = acc / total_length;
                            acc += l;
                            res
                        })
                        .chain(Some(1.0));

                    blender_curve_plot(
                        ui,
                        "color_plot".into(),
                        "Color slope".into(),
                        "Hand".into(),
                        "Cumulative".into(),
                        &mut settings.clock.color_slope,
                        &mut settings.clock.color_start,
                        &mut settings.clock.color_finish,
                        &mut t_iter,
                    );

                    ui.add_space(10.0);

                    acc = 0.0;

                    let mut t_iter = length_iter
                        .map(|l| {
                            let res = acc / total_length;
                            acc += l;
                            res
                        })
                        .chain(Some(1.0));

                    blender_curve_plot(
                        ui,
                        "alpha_plot".into(),
                        "Alpha slope".into(),
                        "Transparent".into(),
                        "Opaque".into(),
                        &mut settings.clock.alpha_slope,
                        &mut settings.clock.alpha_start,
                        &mut settings.clock.alpha_finish,
                        &mut t_iter,
                    );
                });

                ui.horizontal(|ui| {
                    ui.label("Hands");

                    if settings.hands.remaining_capacity() > 0 && ui.button("+").clicked() {
                        settings.hands.push(ClockHand {
                            ty: ClockHandType::Second,
                            angle_offset: 0.0,
                            length: 1.0,
                            color: Rgba::WHITE,
                        });
                    }
                });

                let mut remove_hand = None;

                let max_rect = ui.max_rect();

                Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.with_layout(
                        Layout::left_to_right(Align::Min).with_main_wrap(true),
                        |ui| {
                            for (i, hand) in settings.hands.iter_mut().enumerate() {
                                let size_memory_id = Id::new(("hand_ui_size_mem", i));
                                let size = ui
                                    .data(|data| data.get_temp(size_memory_id).unwrap_or_default());

                                let hand_ui_rect = ui.allocate_at_least(size, Sense::empty()).0;
                                let hand_ui_rect = Rect::from_min_size(
                                    hand_ui_rect.left_top(),
                                    max_rect.size()
                                        - (max_rect.left_top() - hand_ui_rect.left_top()),
                                );
                                let mut hand_ui = ui.new_child(
                                    UiBuilder::new()
                                        .layout(Layout::top_down(Align::Min))
                                        .max_rect(hand_ui_rect),
                                );

                                Frame::group(ui.style()).show(&mut hand_ui, |ui| {
                                    Grid::new(("hands", i)).num_columns(2).show(ui, |ui| {
                                        ui.label("Type");
                                        ComboBox::from_id_salt(("hands_type", i))
                                            .selected_text(hand.ty.id().name())
                                            .show_ui(ui, |ui| {
                                                for &id in ClockHandTypeId::ALL {
                                                    if ui
                                                        .selectable_label(
                                                            id == hand.ty.id(),
                                                            id.name(),
                                                        )
                                                        .clicked()
                                                    {
                                                        if id != hand.ty.id() {
                                                            hand.ty = id.create_default();
                                                        }
                                                        ui.close();
                                                    }
                                                }
                                            });

                                        ui.end_row();

                                        ui.label("Length");
                                        DragValue::new(&mut hand.length)
                                            .range(0.0..=1.0)
                                            .speed(0.05)
                                            .ui(ui);
                                        ui.end_row();

                                        ui.label("Color");
                                        eframe::egui::widgets::color_picker::color_edit_button_rgba(
                                            ui,
                                            &mut hand.color,
                                            eframe::egui::color_picker::Alpha::OnlyBlend,
                                        );
                                        ui.end_row();

                                        ui.label("Angle offset");
                                        ui.drag_angle_tau(&mut hand.angle_offset);
                                        ui.end_row();

                                        match &mut hand.ty {
                                            ClockHandType::Fixed
                                            | ClockHandType::Second
                                            | ClockHandType::Minute
                                            | ClockHandType::Hour12
                                            | ClockHandType::Hour24 => {}
                                            ClockHandType::ManualTime { interval_sec } => {
                                                ui.label("Full rotation");
                                                DragValue::new(interval_sec).suffix("s").ui(ui);

                                                ui.end_row();
                                            }
                                        }

                                        if ui.button("Remove").clicked() {
                                            remove_hand = Some(i);
                                        }
                                    });
                                });

                                let min_size = hand_ui.min_size();

                                ui.data_mut(|data| {
                                    *data.get_temp_mut_or_default(size_memory_id) = min_size
                                });
                            }
                        },
                    );
                });

                if let Some(remove) = remove_hand {
                    settings.hands.remove(remove);
                }
            });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &eframe::egui::Context, frame: &mut eframe::Frame) {
        ctx.request_repaint();

        let settings = self.settings.read();
        let settings_popout = settings.settings_popout;
        let settings_popout_open = settings.settings_popout_open;
        let maximized_bottom_most = settings.maximized_bottom_most;
        drop(settings);
        if settings_popout && !ctx.embed_viewports() {
            if settings_popout_open {
                let mut viewport = ViewportBuilder::default().with_title("Fractal clock settings");
                'pos_size: {
                    let Some(rect) = self.settings_last_embedded_rect else {
                        break 'pos_size;
                    };
                    let Some(outer_pos) = ctx.viewport(|v| {
                        let info = v.input.viewport();

                        let outer_pos = info.outer_rect?.left_top();

                        Some(outer_pos)
                    }) else {
                        break 'pos_size;
                    };

                    viewport.position = Some(outer_pos + rect.left_top().to_vec2());
                    viewport.inner_size = Some(rect.size());
                }
                let settings_clone = self.settings.clone();
                let settings_ui_cb = move |ctx: &egui::Context, _class: ViewportClass| {
                    CentralPanel::default().show(ctx, |ui| {
                        Self::settings_ui(settings_clone.write().deref_mut(), ui);
                    });
                };
                ctx.show_viewport_deferred(self.settings_viewport_id, viewport, settings_ui_cb);
                let settings_popout_open = !ctx.viewport_for(self.settings_viewport_id, |v| {
                    v.input.viewport().close_requested()
                });
                self.settings.write().settings_popout_open = settings_popout_open;
            } else if std::mem::take(OPEN_SETTINGS_POPOUT.lock().deref_mut()) {
                self.settings.write().settings_popout_open = true;
            }
            self.settings_last_embedded_rect = None;
        } else {
            let res = SidePanel::right("settings").show(ctx, |ui| {
                let mut settings = self.settings.write();
                settings.settings_popout_open = true;
                Self::settings_ui(&mut settings, ui);
            });
            self.settings_last_embedded_rect = Some(res.response.rect);
        }

        let x11_display_window =
            || -> Option<(x11_dl::xlib::Xlib, NonNull<x11_dl::xlib::Display>, u64)> {
                let Ok(display) = frame.display_handle() else {
                    return None;
                };

                let Ok(window) = frame.window_handle() else {
                    return None;
                };

                let (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(window)) =
                    (display.as_raw(), window.as_raw())
                else {
                    return None;
                };

                let display = display.display?;

                let Ok(xlib) = x11_dl::xlib::Xlib::open() else {
                    return None;
                };

                let display = display.cast();

                Some((xlib, display, window.window))
            };

        let set_sticky_and_taskbar = |value: bool| {
            let Some((xlib, display, window)) = x11_display_window() else {
                return;
            };

            let display = display.as_ptr();

            let wm_state_atom =
                unsafe { (xlib.XInternAtom)(display, c"_NET_WM_STATE".as_ptr(), 0) };

            let wm_state_sticky_atom =
                unsafe { (xlib.XInternAtom)(display, c"_NET_WM_STATE_STICKY".as_ptr(), 0) };
            let wm_state_skip_taskbar_atom =
                unsafe { (xlib.XInternAtom)(display, c"_NET_WM_STATE_SKIP_TASKBAR".as_ptr(), 0) };

            let root = unsafe { (xlib.XDefaultRootWindow)(display) };

            let action = if value {
                1 // _NET_WM_STATE_ADD
            } else {
                0 // _NET_WM_STATE_REMOVE
            };

            let mut event = x11_dl::xlib::XClientMessageEvent {
                type_: x11_dl::xlib::ClientMessage,
                serial: 0,
                send_event: 1,
                display,
                window,
                message_type: wm_state_atom,
                format: 32,
                data: [
                    action,
                    wm_state_sticky_atom,
                    wm_state_skip_taskbar_atom,
                    0,
                    0,
                ]
                .into(),
            };

            let mask =
                x11_dl::xlib::SubstructureRedirectMask | x11_dl::xlib::SubstructureNotifyMask;

            unsafe { (xlib.XSendEvent)(display, root, 0, mask, &raw mut event as *mut _) };

            if maximized_bottom_most {
                unsafe { (xlib.XLowerWindow)(display, window) };
            }

            unsafe { (xlib.XFlush)(display) };
        };

        match (maximized_bottom_most, self.window_lowering) {
            (false, WindowLoweringState::NotLowered) | (true, WindowLoweringState::Lowered) => {}

            (true, WindowLoweringState::NotLowered) => {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
                ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::AlwaysOnBottom));
                ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
                ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(true));

                
                self.window_lowering = WindowLoweringState::LoweringStep1;
            }
            (true, WindowLoweringState::LoweringStep1) => {
                let maximized_rect = ctx.viewport(|v| {
                    let info = v.input.viewport();
                    info.maximized
                        .ok_or(())
                        .and_then(|v| v.then_some(info.outer_rect.ok_or(())).transpose())
                });

                match maximized_rect {
                    Ok(None) => {}
                    Ok(Some(rect)) => {
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
                        ctx.send_viewport_cmd(ViewportCommand::InnerSize(rect.size()));
                        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(rect.left_top()));
                        set_sticky_and_taskbar(true);
                        self.window_lowering = WindowLoweringState::Lowered;
                    }
                    Err(()) => {
                        eprintln!("Error querying window position");
                        self.window_lowering = WindowLoweringState::Lowered;
                    }
                }
            }
            (false, WindowLoweringState::Lowered | WindowLoweringState::LoweringStep1) => {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
                ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::Normal));
                ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
                ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(false));
                set_sticky_and_taskbar(false);

                self.window_lowering = WindowLoweringState::NotLowered;
            }
        }

        let painter = ctx.layer_painter(LayerId::background());

        painter.add(Shape::Callback(PaintCallback {
            rect: ctx.available_rect(),
            callback: self.render_callback.clone(),
        }));
    }

    fn clear_color(&self, _visuals: &eframe::egui::Visuals) -> [f32; 4] {
        let bg = self.settings.read().background.to_array();
        [
            ecolor::gamma_from_linear(bg[0]),
            ecolor::gamma_from_linear(bg[1]),
            ecolor::gamma_from_linear(bg[2]),
            bg[3],
        ]
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Ok(s) = ron::to_string(self.settings.read().deref()) {
            storage.set_string("settings", s);
        }
    }
}

#[cfg(unix)]
fn unix_process_name() -> &'static str {
    static CACHE: RwLock<Option<&'static str>> = RwLock::new(None);

    if let Some(v) = CACHE.read().deref() {
        return v;
    }

    let mut cache = CACHE.write();
    if let Some(v) = cache.deref() {
        return v;
    }

    let unix_process_name = 'get_unix_process_name: {
        use std::{fs::File, path::Path};

        let Ok(mut cmdline) = File::open("/proc/self/cmdline") else {
            break 'get_unix_process_name CARGO_PKG_NAME.into();
        };

        let mut first_arg = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            use std::io::Read;

            let Ok(read) = cmdline.read(&mut buf) else {
                break 'get_unix_process_name CARGO_PKG_NAME.into();
            };

            if read == 0 {
                break;
            }

            let buf = &buf[..read];
            let zero = buf.iter().position(|&v| v == 0);

            match zero {
                None => first_arg.extend_from_slice(buf),
                Some(zero) => {
                    first_arg.extend_from_slice(&buf[..zero]);
                    break;
                }
            }
        }
        let utf8 = String::from_utf8_lossy(&first_arg);
        let path: &Path = utf8.deref().as_ref();

        path.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| CARGO_PKG_NAME.into())
    };

    let r = Box::leak(Box::<str>::from(unix_process_name));
    *cache = Some(r);
    r
}

#[allow(clippy::too_many_arguments)]
fn blender_curve_plot(
    ui: &mut Ui,
    id: Id,
    title: WidgetText,
    min_text: WidgetText,
    max_text: WidgetText,
    slope: &mut f32,
    start: &mut f32,
    finish: &mut f32,
    t_iter: &mut dyn Iterator<Item = f32>,
) -> Response {
    let plot_size = 100.0;
    let grab_size = 14.0;
    let grab_inner_pad = 5.0;
    let grab_outer_pad = 1.5;

    let values_pad = ui.style().spacing.item_spacing.y;

    let values_height_mem_id = id.with("vhm");

    let values_height = ui.data(|data| data.get_temp(values_height_mem_id).unwrap_or(50.0));

    let element_width = plot_size + grab_size * 2.0 + grab_inner_pad * 2.0 + grab_outer_pad * 2.0;

    let title_galley = title.into_galley(
        ui,
        Some(TextWrapMode::Wrap),
        element_width,
        FontSelection::Default,
    );

    let element_height = plot_size
        + grab_size
        + grab_outer_pad * 2.0
        + grab_inner_pad
        + grab_size
        + values_height
        + values_pad
        + title_galley.size().y;

    let (rect, response) =
        ui.allocate_exact_size(vec2(element_width, element_height), Sense::hover());

    let element_rect = Rect::from_min_size(
        pos2(rect.left(), rect.top() + title_galley.size().y),
        vec2(
            rect.width(),
            rect.height() - values_pad - values_height - title_galley.size().y,
        ),
    );
    let values_rect = Rect::from_min_size(
        pos2(rect.left(), rect.bottom() - values_height),
        vec2(rect.width(), values_height),
    );

    let padded_rect = element_rect.shrink(grab_outer_pad);

    let start_rect = Rect::from_min_size(
        padded_rect.left_top(),
        vec2(
            grab_size,
            padded_rect.height() - grab_inner_pad - grab_size / 2.0,
        ),
    );
    let finish_rect = Rect::from_min_size(
        pos2(padded_rect.right() - grab_size, padded_rect.top()),
        vec2(
            grab_size,
            padded_rect.height() - grab_inner_pad - grab_size / 2.0,
        ),
    );
    let plot_rect = Rect::from_min_max(
        pos2(
            padded_rect.left() + grab_size + grab_inner_pad,
            padded_rect.top() + grab_size / 2.0,
        ),
        pos2(
            padded_rect.right() - grab_size - grab_inner_pad,
            padded_rect.bottom() - grab_inner_pad - grab_size,
        ),
    );

    let slope_rect = Rect::from_min_size(
        pos2(
            plot_rect.left() - grab_size / 2.0,
            plot_rect.bottom() + grab_inner_pad,
        ),
        vec2(plot_rect.width() + grab_size, grab_size),
    );

    let start_resp = ui.allocate_rect(start_rect, Sense::click_and_drag());
    let finish_resp = ui.allocate_rect(finish_rect, Sense::click_and_drag());
    let slope_resp = ui.allocate_rect(slope_rect, Sense::click_and_drag());

    if start_resp.is_pointer_button_down_on()
        && let Some(mouse_pos) = start_resp.interact_pointer_pos()
    {
        *start = 1.0 - ((mouse_pos.y - plot_rect.top()) / plot_rect.height()).clamp(0.0, 1.0);
    }

    if finish_resp.is_pointer_button_down_on()
        && let Some(mouse_pos) = finish_resp.interact_pointer_pos()
    {
        *finish = 1.0 - ((mouse_pos.y - plot_rect.top()) / plot_rect.height()).clamp(0.0, 1.0);
    }

    if slope_resp.is_pointer_button_down_on()
        && let Some(mouse_pos) = slope_resp.interact_pointer_pos()
    {
        *slope = remap(
            mouse_pos.x,
            (slope_rect.left() + grab_size / 2.0)..=(slope_rect.right() - grab_size / 2.0),
            -5.0..=5.0,
        );
    }

    let painter = ui.painter_at(rect);

    let style = ui.style();

    painter.galley(
        pos2(
            rect.left() + (rect.width() - title_galley.size().x) / 2.0,
            rect.top(),
        ),
        title_galley,
        style.visuals.text_color(),
    );

    painter.rect_filled(plot_rect, 0.0, style.visuals.extreme_bg_color);

    for i in 0..5 {
        let x = plot_rect.left() + (i + 1) as f32 * plot_rect.width() / 6.0;
        let y = plot_rect.top() + (i + 1) as f32 * plot_rect.height() / 6.0;

        painter.line_segment(
            [pos2(x, plot_rect.top()), pos2(x, plot_rect.bottom())],
            Stroke::new(1.0, style.visuals.faint_bg_color),
        );
        painter.line_segment(
            [pos2(plot_rect.left(), y), pos2(plot_rect.right(), y)],
            Stroke::new(1.0, style.visuals.faint_bg_color),
        );
    }

    let min_galley = min_text.into_galley(
        ui,
        Some(TextWrapMode::Wrap),
        plot_rect.width(),
        FontSelection::default(),
    );
    let max_galley = max_text.into_galley(
        ui,
        Some(TextWrapMode::Wrap),
        plot_rect.width(),
        FontSelection::default(),
    );

    painter.galley(
        pos2(
            plot_rect.left() + (plot_rect.width() - min_galley.size().x) / 2.0,
            plot_rect.bottom() - min_galley.size().y,
        ),
        min_galley,
        style.visuals.weak_text_color(),
    );

    painter.galley(
        pos2(
            plot_rect.left() + (plot_rect.width() - max_galley.size().x) / 2.0,
            plot_rect.top(),
        ),
        max_galley,
        style.visuals.weak_text_color(),
    );

    let path_points: Vec<_> = t_iter
        .map(|t| {
            let u = blender(*slope, *start, *finish, t);

            let x = plot_rect.left() + t * plot_rect.width();
            let y = plot_rect.top() + (1.0 - u) * plot_rect.height();
            pos2(x, y)
        })
        .collect();

    painter.add(PathShape::line(
        path_points,
        PathStroke::new(2.0, Color32::from_rgb(255, 100, 100)),
    ));

    painter.rect_stroke(
        plot_rect,
        0.0,
        Stroke::new(1.5, Color32::from_gray(200)),
        StrokeKind::Middle,
    );

    let start_stroke = if start_resp.is_pointer_button_down_on() {
        Stroke::new(1.0, Color32::from_rgb(255, 200, 200))
    } else if start_resp.hovered() {
        Stroke::new(1.0, Color32::from_rgb(255, 180, 180))
    } else {
        Stroke::NONE
    };

    let start_fill = if start_resp.is_pointer_button_down_on() {
        Color32::from_rgb(220, 80, 80)
    } else {
        Color32::from_rgb(255, 100, 100)
    };

    let finish_stroke = if finish_resp.is_pointer_button_down_on() {
        Stroke::new(1.0, Color32::from_rgb(255, 200, 200))
    } else if finish_resp.hovered() {
        Stroke::new(1.0, Color32::from_rgb(255, 180, 180))
    } else {
        Stroke::NONE
    };

    let finish_fill = if finish_resp.is_pointer_button_down_on() {
        Color32::from_rgb(220, 80, 80)
    } else {
        Color32::from_rgb(255, 100, 100)
    };

    let slope_stroke = if slope_resp.is_pointer_button_down_on() {
        Stroke::new(1.0, Color32::from_rgb(255, 200, 200))
    } else if slope_resp.hovered() {
        Stroke::new(1.0, Color32::from_rgb(255, 180, 180))
    } else {
        Stroke::NONE
    };

    let slope_fill = if slope_resp.is_pointer_button_down_on() {
        Color32::from_rgb(220, 80, 80)
    } else {
        Color32::from_rgb(255, 100, 100)
    };

    painter.rect_filled(start_rect.shrink(6.0), 2.0, style.visuals.code_bg_color);
    painter.rect_filled(finish_rect.shrink(6.0), 2.0, style.visuals.code_bg_color);
    painter.rect_filled(slope_rect.shrink(6.0), 2.0, style.visuals.code_bg_color);

    painter.circle(
        pos2(
            start_rect.left() + grab_size / 2.0,
            (1.0 - *start) * plot_rect.height() + plot_rect.top(),
        ),
        grab_size / 2.0,
        start_fill,
        start_stroke,
    );
    painter.circle(
        pos2(
            finish_rect.left() + grab_size / 2.0,
            (1.0 - *finish) * plot_rect.height() + plot_rect.top(),
        ),
        grab_size / 2.0,
        finish_fill,
        finish_stroke,
    );
    painter.circle(
        pos2(
            remap_clamp(*slope, -5.0..=5.0, 0.0..=1.0) * plot_rect.width() + plot_rect.left(),
            slope_rect.top() + grab_size / 2.0,
        ),
        grab_size / 2.0,
        slope_fill,
        slope_stroke,
    );

    let value_width = (values_rect.width() - ui.style().spacing.item_spacing.x * 2.0) / 3.0;

    let values_start_rect =
        Rect::from_min_size(values_rect.left_top(), vec2(value_width, values_height));
    let values_slope_rect = Rect::from_min_size(
        pos2(
            values_rect.center().x - value_width / 2.0,
            values_rect.top(),
        ),
        vec2(value_width, values_height),
    );
    let values_finish_rect = Rect::from_min_size(
        pos2(values_rect.right() - value_width, values_rect.top()),
        vec2(value_width, values_height),
    );

    let mut start_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(values_start_rect)
            .layout(Layout::top_down_justified(Align::Center)),
    );
    start_ui.label("Start");
    DragValue::new(start)
        .fixed_decimals(3)
        .range(0.0..=1.0)
        .speed(0.005)
        .ui(&mut start_ui);

    let start_ui_height = start_ui.min_size().y;

    let mut slope_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(values_slope_rect)
            .layout(Layout::top_down_justified(Align::Center)),
    );
    slope_ui.label("Slope");
    DragValue::new(slope)
        .fixed_decimals(3)
        .speed(0.05)
        .ui(&mut slope_ui);

    let slope_ui_height = slope_ui.min_size().y;

    let mut finish_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(values_finish_rect)
            .layout(Layout::top_down_justified(Align::Center)),
    );
    finish_ui.label("End");
    DragValue::new(finish)
        .fixed_decimals(3)
        .range(0.0..=1.0)
        .speed(0.005)
        .ui(&mut finish_ui);

    let finish_ui_height = finish_ui.min_size().y;

    let max_ui_height = start_ui_height.max(slope_ui_height).max(finish_ui_height);
    ui.data_mut(|data| *data.get_temp_mut_or_default(values_height_mem_id) = max_ui_height);

    ui.advance_cursor_after_rect(rect);

    response
}

const MAX_HAND_COUNT: usize = 64;

const COMPUTE_SHADER: &str = const_format::formatcp!(
    r#"
#version 430 core
#define HALF_PI (3.141592/2)
#define MAX_HAND_COUNT {MAX_HAND_COUNT}

struct ClockHandData {{
    float angle;
    float length;
    // pad 2 floats
    vec4 color;
}};

struct ClockHandFractData {{
    vec4 color;
    vec2 pos;
    float angle;
}};

struct Vertex {{
    vec2 pos;
    // pad 2 floats
    vec4 color;
}};

layout(local_size_x = 1, local_size_y = 1) in;

layout(binding = 0, std140) uniform handDataBuffer {{
  ClockHandData handData[MAX_HAND_COUNT];
}};

layout(binding = 1, std140) buffer fractalDataInBuffer {{
  readonly ClockHandFractData handFracInData[];
}};

layout(binding = 2, std140) buffer fractalDataOutBuffer {{
  writeonly ClockHandFractData handFracOutData[];
}};

layout(binding = 3, std140) buffer vertBuffer {{
  writeonly Vertex verts[];
}};
    
uniform float length_scale;
uniform float alpha_scale;
uniform float color_blend;

void main() {{
  const uint id = gl_GlobalInvocationID.x;
  const uint hand_id = gl_GlobalInvocationID.y;
  const uint hand_count = gl_NumWorkGroups.y;
  const uint out_start = id * hand_count;

  ClockHandFractData inp = handFracInData[id];

  ClockHandData hand = handData[hand_id];
  uint out_pos = out_start + hand_id;

  float angle = inp.angle + hand.angle;
  float length = hand.length * length_scale;

  float x = inp.pos.x + cos(angle - HALF_PI) * length;
  float y = inp.pos.y + sin(angle - HALF_PI) * length;

  vec4 color = (inp.color * color_blend) + (hand.color * (1 - color_blend));

  handFracOutData[out_pos].pos = vec2(x, y);
  handFracOutData[out_pos].angle = angle;
  handFracOutData[out_pos].color = color;

  verts[out_pos].pos = vec2(x, y);
  // verts[out_pos].color = color * (1 - alpha_scale);
  verts[out_pos].color = vec4(color.rgb, color.a * alpha_scale);
  // verts[out_pos].color = vec4(1.2, 3.4, 5.6, 7.8);
}}

"#
);

const VERT_SHADER: &str = r#"
#version 430 core

layout(location = 0) in vec2 pos;
layout(location = 1) in vec4 in_color;

uniform float aspect_ratio; // width/height
// uniform vec4 render_rect; // xywh (xyzw swizzle)

out vec4 color;

void main() {

    // vec2 pos_normalized = (pos + 1) / 2;

    // vec2 pos_scaled = pos_normalized.xy * render_rect.zw + render_rect.xy;
    // vec2 pos_ndc = pos_scaled * 2 - 1;
    vec2 pos_fixed;

    if (aspect_ratio > 1) {
        pos_fixed = vec2(pos.x / aspect_ratio, -pos.y);
    }
    else {
        pos_fixed = vec2(pos.x, -pos.y * aspect_ratio);
    }

    gl_Position = vec4(pos_fixed, 0, 1);
    color = in_color;
}
"#;

const FRAG_SHADER: &str = r#"
#version 430 core

in vec4 color;
out vec4 out_color;

void main() {
    out_color = color;
}
"#;

#[repr(C, align(8))]
#[derive(Debug, Default, Clone, Copy)]
struct Vec2([f32; 2]);

#[repr(C, align(16))]
#[derive(Debug, Default, Clone, Copy)]
struct Vec4([f32; 4]);

impl From<[f32; 2]> for Vec2 {
    fn from(value: [f32; 2]) -> Self {
        Self(value)
    }
}
impl From<[f32; 4]> for Vec4 {
    fn from(value: [f32; 4]) -> Self {
        Self(value)
    }
}
impl From<Vec2> for [f32; 2] {
    fn from(val: Vec2) -> Self {
        val.0
    }
}
impl From<Vec4> for [f32; 4] {
    fn from(val: Vec4) -> Self {
        val.0
    }
}

impl Serialize for Vec4 {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Vec4 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Ok(Self(Deserialize::deserialize(deserializer)?))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClockHandTypeId {
    Fixed,
    Second,
    Minute,
    Hour12,
    Hour24,
    ManualTime,
}

impl ClockHandTypeId {
    const ALL: &[Self] = &[
        Self::Fixed,
        Self::Second,
        Self::Minute,
        Self::Hour12,
        Self::Hour24,
        Self::ManualTime,
    ];

    fn name(&self) -> &'static str {
        match self {
            Self::Fixed => "Fixed",
            Self::Second => "Second",
            Self::Minute => "Minute",
            Self::Hour12 => "Hour (12 hours)",
            Self::Hour24 => "Hour (24 hours)",
            Self::ManualTime => "Manual time interval",
        }
    }

    fn create_default(&self) -> ClockHandType {
        match self {
            Self::Fixed => ClockHandType::Fixed,
            Self::Second => ClockHandType::Second,
            Self::Minute => ClockHandType::Minute,
            Self::Hour12 => ClockHandType::Hour12,
            Self::Hour24 => ClockHandType::Hour24,
            Self::ManualTime => ClockHandType::ManualTime { interval_sec: 60.0 },
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
enum ClockHandType {
    Fixed,
    Second,
    Minute,
    Hour12,
    Hour24,
    ManualTime { interval_sec: f64 },
}

impl ClockHandType {
    fn id(&self) -> ClockHandTypeId {
        match self {
            Self::Fixed => ClockHandTypeId::Fixed,
            Self::Second => ClockHandTypeId::Second,
            Self::Minute => ClockHandTypeId::Minute,
            Self::Hour12 => ClockHandTypeId::Hour12,
            Self::Hour24 => ClockHandTypeId::Hour24,
            Self::ManualTime { .. } => ClockHandTypeId::ManualTime,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ClockHand {
    ty: ClockHandType,
    angle_offset: f32,
    length: f32,
    color: Rgba,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
struct ClockHandData {
    angle: f32,
    length: f32,
    color: Vec4,
}

#[repr(C)]
#[derive(Debug)]
struct ClockHandFractData {
    color: Vec4,
    pos: Vec2,
    angle: f32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct Vertex {
    pos: Vec2,
    color: Vec4,
}

#[derive(Debug, thiserror::Error)]
enum ClockRendererCreationError {
    #[error("Creating shaders:\n{0}")]
    CreateShader(String),

    #[error("Compiling compute shader:\n{0}")]
    CompileComputeShader(String),

    #[error("Compiling vertex shader:\n{0}")]
    CompileVertexShader(String),

    #[error("Compiling fragment shader:\n{0}")]
    CompileFragmentShader(String),

    #[error("Creating programs:\n{0}")]
    CreateProgram(String),

    #[error("Linking compute program:\n{0}")]
    LinkComputeProgram(String),

    #[error("Linking render program:\n{0}")]
    LinkRenderProgram(String),

    #[cfg(not(target_arch = "wasm32"))]
    #[error("Compute shader uniform not found: {0}")]
    ComputeUniformNotFound(&'static str),

    #[cfg(not(target_arch = "wasm32"))]
    #[error("Vertex shader uniform not found: {0}")]
    RenderUniformNotFound(&'static str),

    #[error("Creating buffers:\n{0}")]
    CreateBuffer(String),

    #[error("Creating vertex array:\n{0}")]
    CreateVertexArray(String),
}

struct ClockRenderer {
    compute_program: glow::Program,
    render_program: glow::Program,

    compute_length_scale_location: glow::UniformLocation,
    compute_alpha_scale_location: glow::UniformLocation,
    compute_color_blend_location: glow::UniformLocation,

    render_aspect_ratio_location: glow::UniformLocation,

    hands_buffer: glow::Buffer,
    input_buffer: glow::Buffer,
    output_buffer: glow::Buffer,
    verts_buffer: glow::Buffer,
    index_buffer: glow::Buffer,

    verts_array: glow::VertexArray,

    last_iterations: Option<usize>,
    last_hands: Option<usize>,
}

impl ClockRenderer {
    pub fn create(gl: &glow::Context) -> Result<Self, ClockRendererCreationError> {
        unsafe {
            let compute_shader = gl
                .create_shader(glow::COMPUTE_SHADER)
                .map_err(ClockRendererCreationError::CreateShader)?;
            let vertex_shader = gl
                .create_shader(glow::VERTEX_SHADER)
                .map_err(ClockRendererCreationError::CreateShader)?;
            let fragment_shader = gl
                .create_shader(glow::FRAGMENT_SHADER)
                .map_err(ClockRendererCreationError::CreateShader)?;

            gl.shader_source(compute_shader, COMPUTE_SHADER);
            gl.shader_source(vertex_shader, VERT_SHADER);
            gl.shader_source(fragment_shader, FRAG_SHADER);

            gl.compile_shader(compute_shader);

            if !gl.get_shader_compile_status(compute_shader) {
                let info = gl.get_shader_info_log(compute_shader);
                return Err(ClockRendererCreationError::CompileComputeShader(info));
            }

            gl.compile_shader(vertex_shader);

            if !gl.get_shader_compile_status(vertex_shader) {
                let info = gl.get_shader_info_log(vertex_shader);
                return Err(ClockRendererCreationError::CompileVertexShader(info));
            }

            gl.compile_shader(fragment_shader);

            if !gl.get_shader_compile_status(fragment_shader) {
                let info = gl.get_shader_info_log(fragment_shader);
                return Err(ClockRendererCreationError::CompileFragmentShader(info));
            }

            let compute_program = gl
                .create_program()
                .map_err(ClockRendererCreationError::CreateProgram)?;
            let render_program = gl
                .create_program()
                .map_err(ClockRendererCreationError::CreateProgram)?;

            gl.attach_shader(compute_program, compute_shader);

            gl.attach_shader(render_program, vertex_shader);
            gl.attach_shader(render_program, fragment_shader);

            gl.link_program(compute_program);

            if !gl.get_program_link_status(compute_program) {
                let info = gl.get_program_info_log(compute_program);
                return Err(ClockRendererCreationError::LinkComputeProgram(info));
            }

            gl.link_program(render_program);

            if !gl.get_program_link_status(render_program) {
                let info = gl.get_program_info_log(render_program);
                return Err(ClockRendererCreationError::LinkRenderProgram(info));
            }

            gl.detach_shader(compute_program, compute_shader);
            gl.detach_shader(render_program, vertex_shader);
            gl.detach_shader(render_program, fragment_shader);

            gl.delete_shader(compute_shader);
            gl.delete_shader(vertex_shader);
            gl.delete_shader(vertex_shader);

            let compute_length_scale_location = gl
                .get_uniform_location(compute_program, "length_scale")
                .ok_or(ClockRendererCreationError::ComputeUniformNotFound(
                    "length_scale",
                ))?;

            let compute_alpha_scale_location = gl
                .get_uniform_location(compute_program, "alpha_scale")
                .ok_or(ClockRendererCreationError::ComputeUniformNotFound(
                    "alpha_scale",
                ))?;

            let compute_color_blend_location = gl
                .get_uniform_location(compute_program, "color_blend")
                .ok_or(ClockRendererCreationError::ComputeUniformNotFound(
                    "color_blend",
                ))?;

            let render_aspect_ratio_location = gl
                .get_uniform_location(render_program, "aspect_ratio")
                .ok_or(ClockRendererCreationError::RenderUniformNotFound(
                    "aspect_ratio",
                ))?;

            let hands_buffer = gl
                .create_buffer()
                .map_err(ClockRendererCreationError::CreateBuffer)?;
            let input_buffer = gl
                .create_buffer()
                .map_err(ClockRendererCreationError::CreateBuffer)?;
            let output_buffer = gl
                .create_buffer()
                .map_err(ClockRendererCreationError::CreateBuffer)?;
            let verts_buffer = gl
                .create_buffer()
                .map_err(ClockRendererCreationError::CreateBuffer)?;
            let index_buffer = gl
                .create_buffer()
                .map_err(ClockRendererCreationError::CreateBuffer)?;

            let verts_array = gl
                .create_vertex_array()
                .map_err(ClockRendererCreationError::CreateVertexArray)?;

            gl.bind_buffer(glow::ARRAY_BUFFER, Some(verts_buffer));
            gl.bind_vertex_array(Some(verts_array));

            gl.vertex_attrib_pointer_f32(
                0,
                2,
                glow::FLOAT,
                false,
                size_of::<Vertex>() as i32,
                std::mem::offset_of!(Vertex, pos) as i32,
            );
            gl.vertex_attrib_pointer_f32(
                1,
                4,
                glow::FLOAT,
                false,
                size_of::<Vertex>() as i32,
                std::mem::offset_of!(Vertex, color) as i32,
            );
            gl.enable_vertex_attrib_array(0);
            gl.enable_vertex_attrib_array(1);

            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);

            Ok(Self {
                compute_program,
                render_program,
                compute_length_scale_location,
                compute_alpha_scale_location,
                compute_color_blend_location,
                render_aspect_ratio_location,
                hands_buffer,
                input_buffer,
                output_buffer,
                verts_buffer,
                index_buffer,
                verts_array,

                last_iterations: None,
                last_hands: None,
            })
        }
    }

    pub fn render(
        &mut self,
        gl: &glow::Context,
        settings: &ClockRendererSettings,
        hands: &[ClockHandData],
        scale: f32,
        width_over_height: f32,
    ) {
        let hands_len = hands.len().min(MAX_HAND_COUNT);

        let lines = (1..=settings.iterations)
            .map(|r| hands_len.pow(r as u32))
            .sum::<usize>();

        unsafe {
            gl.enable(glow::BLEND);
            gl.blend_equation(glow::FUNC_ADD);
            gl.blend_func_separate(
                glow::SRC_ALPHA,
                glow::ONE_MINUS_SRC_ALPHA,
                glow::SRC_ALPHA,
                glow::DST_ALPHA,
            );

            let iterations = settings.iterations;
            if Some(iterations) != self.last_iterations || Some(hands_len) != self.last_hands {
                self.last_iterations = Some(iterations);
                self.last_hands = Some(hands_len);

                let max_outputs = hands_len.pow(iterations as u32);
                let verts = lines + 1;

                let indices = {
                    let mut indices = Vec::with_capacity(verts - 1);

                    let mut next_index = 1u32;

                    let mut last_gen_index_count = 1;
                    let mut last_gen_first_index = 0;

                    for _ in 0..iterations {
                        let new_first_index = next_index;

                        for i in 0..last_gen_index_count {
                            let last_gen_index = i + last_gen_first_index;
                            for _ in 0..hands_len {
                                let index = next_index;
                                next_index += 1;
                                indices.push([last_gen_index, index]);
                            }
                        }

                        last_gen_first_index = new_first_index;
                        last_gen_index_count *= hands_len as u32;
                    }

                    assert_eq!(indices.len(), verts - 1);

                    indices.reverse();

                    indices
                };

                gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, Some(self.input_buffer));
                gl.buffer_data_size(
                    glow::SHADER_STORAGE_BUFFER,
                    (max_outputs * size_of::<ClockHandFractData>()) as i32,
                    glow::DYNAMIC_READ,
                );

                gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, Some(self.output_buffer));
                gl.buffer_data_size(
                    glow::SHADER_STORAGE_BUFFER,
                    (max_outputs * size_of::<ClockHandFractData>()) as i32,
                    glow::DYNAMIC_READ,
                );

                gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, Some(self.verts_buffer));
                gl.buffer_data_size(
                    glow::SHADER_STORAGE_BUFFER,
                    (verts * size_of::<Vertex>()) as i32,
                    glow::DYNAMIC_READ,
                );

                gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, None);

                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.index_buffer));
                let byte_buf = std::slice::from_raw_parts(
                    indices.as_ptr().cast::<u8>(),
                    indices.len() * size_of::<[u32; 2]>(),
                );
                gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, byte_buf, glow::STATIC_DRAW);
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
            }

            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(self.hands_buffer));

            let byte_buf = std::slice::from_raw_parts(
                hands.as_ptr().cast::<u8>(),
                size_of::<ClockHandData>() * hands_len,
            );
            gl.buffer_data_u8_slice(glow::UNIFORM_BUFFER, byte_buf, glow::DYNAMIC_COPY);

            gl.bind_buffer(glow::UNIFORM_BUFFER, None);

            gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, Some(self.input_buffer));

            let initial_frac: ClockHandFractData = ClockHandFractData {
                pos: Vec2([0.0; 2]),
                color: Vec4(settings.center_color),
                angle: 0.0,
            };

            let byte_buf = std::slice::from_raw_parts(
                (&initial_frac as *const ClockHandFractData).cast::<u8>(),
                size_of_val(&initial_frac),
            );
            gl.buffer_sub_data_u8_slice(glow::SHADER_STORAGE_BUFFER, 0, byte_buf);

            gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, Some(self.verts_buffer));

            let initial_vert = Vertex {
                pos: Vec2([0.0; 2]),
                color: Vec4(settings.center_color),
            };

            let byte_buf = std::slice::from_raw_parts(
                (&initial_vert as *const Vertex).cast::<u8>(),
                size_of_val(&initial_vert),
            );
            gl.buffer_sub_data_u8_slice(glow::SHADER_STORAGE_BUFFER, 0, byte_buf);

            gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, None);

            gl.use_program(Some(self.compute_program));

            gl.bind_buffer_base(glow::UNIFORM_BUFFER, 0, Some(self.hands_buffer));

            let mut vertex_offset = 1;

            for iter in 0..iterations as u32 {
                let inputs = hands_len.pow(iter);
                let outputs = hands_len.pow(iter + 1);

                let t = if iterations <= 1 {
                    0.0
                } else {
                    iter as f32 / (iterations - 1) as f32
                };

                let length_scale = blender(
                    settings.length_slope,
                    settings.length_start,
                    settings.length_finish,
                    t,
                ) * scale;
                let alpha_scale = blender(
                    settings.alpha_slope,
                    settings.alpha_start,
                    settings.alpha_finish,
                    t,
                );
                let color_blend = blender(
                    settings.color_slope,
                    settings.color_start,
                    settings.color_finish,
                    t,
                );

                gl.uniform_1_f32(Some(&self.compute_length_scale_location), length_scale);
                gl.uniform_1_f32(Some(&self.compute_alpha_scale_location), alpha_scale);
                gl.uniform_1_f32(Some(&self.compute_color_blend_location), color_blend);

                gl.bind_buffer_base(glow::SHADER_STORAGE_BUFFER, 1, Some(self.input_buffer));
                gl.bind_buffer_base(glow::SHADER_STORAGE_BUFFER, 2, Some(self.output_buffer));
                #[allow(clippy::identity_op)]
                gl.bind_buffer_range(
                    glow::SHADER_STORAGE_BUFFER,
                    3,
                    Some(self.verts_buffer),
                    (vertex_offset * size_of::<Vertex>()) as i32,
                    (outputs * size_of::<Vertex>()) as i32,
                );

                gl.dispatch_compute(inputs as u32, hands_len as u32, 1);

                gl.memory_barrier(glow::SHADER_STORAGE_BUFFER);

                gl.bind_buffer_base(glow::SHADER_STORAGE_BUFFER, 1, None);
                gl.bind_buffer_base(glow::SHADER_STORAGE_BUFFER, 2, None);
                gl.bind_buffer_base(glow::SHADER_STORAGE_BUFFER, 3, None);

                gl.memory_barrier(glow::SHADER_STORAGE_BUFFER);

                std::mem::swap(&mut self.input_buffer, &mut self.output_buffer);
                vertex_offset += outputs;
            }

            gl.bind_buffer_base(glow::UNIFORM_BUFFER, 0, None);

            gl.use_program(Some(self.render_program));

            gl.uniform_1_f32(Some(&self.render_aspect_ratio_location), width_over_height);

            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.verts_buffer));
            gl.bind_vertex_array(Some(self.verts_array));

            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.index_buffer));

            gl.draw_elements(glow::LINES, lines as i32 * 2, glow::UNSIGNED_INT, 0);

            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ClockRendererSettings {
    center_color: [f32; 4],

    length_slope: f32,
    length_start: f32,
    length_finish: f32,

    alpha_slope: f32,
    alpha_start: f32,
    alpha_finish: f32,

    color_slope: f32,
    color_start: f32,
    color_finish: f32,

    iterations: usize,
}

fn blender(slope: f32, start: f32, finish: f32, x: f32) -> f32 {
    let a = if slope > 0.0 {
        slope + 1.0
    } else {
        1.0 / (-slope + 1.0)
    };

    (finish - start) * x.powf(a) + start
}
