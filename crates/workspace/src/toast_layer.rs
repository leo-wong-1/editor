use std::rc::Rc;
use std::time::Duration;
use std::time::Instant;

use gpui::AnyView;
use gpui::App;
use gpui::Context;
use gpui::DismissEvent;
use gpui::ElementId;
use gpui::Entity;
use gpui::EntityId;
use gpui::FocusHandle;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ManagedView;
use gpui::MouseButton;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::Window;
use gpui::div;
use gpui::px;
use ui::animation::AnimationDirection;
use ui::animation::DefaultAnimations as _;
use ui::h_flex;
use ui::v_flex;

use crate::WorkspaceActions;
use crate::toast;

const DEFAULT_TOAST_DURATION: Duration = Duration::from_secs(10);
const MINIMUM_RESUME_DURATION: Duration = Duration::from_millis(800);

pub(crate) fn init(workspace_actions: &mut WorkspaceActions) {
    workspace_actions.register_action(|_workspace, _: &toast::RunAction, window, cx| {
        let workspace = cx.entity();
        let window = window.window_handle();
        cx.defer(move |cx| {
            let action = workspace
                .read(cx)
                .toast_layer
                .read(cx)
                .active_toast
                .as_ref()
                .and_then(|active_toast| active_toast.action.clone());

            if let Some(on_click) = action.and_then(|action| action.on_click) {
                window
                    .update(cx, |_, window, cx| {
                        on_click(window, cx);
                    })
                    .ok();
            }
        });
    });
}

pub trait ToastView: ManagedView {
    fn action(&self) -> Option<ToastAction>;

    fn auto_dismiss(&self) -> bool {
        true
    }
}

#[derive(Clone)]
pub struct ToastAction {
    pub id: ElementId,
    pub label: SharedString,
    #[allow(clippy::type_complexity)]
    pub on_click: Option<Rc<dyn Fn(&mut Window, &mut App) + 'static>>,
}

impl ToastAction {
    #[allow(clippy::type_complexity)]
    pub fn new(label: SharedString, on_click: Option<Rc<dyn Fn(&mut Window, &mut App) + 'static>>) -> Self {
        let id = ElementId::Name(label.clone());

        Self { id, label, on_click }
    }
}

trait ToastViewHandle {
    fn view(&self) -> AnyView;
}

impl<V: ToastView> ToastViewHandle for Entity<V> {
    fn view(&self) -> AnyView {
        self.clone().into()
    }
}

struct ActiveToast {
    id: EntityId,
    toast: Box<dyn ToastViewHandle>,
    action: Option<ToastAction>,
    _subscriptions: [Subscription; 1],
    focus_handle: FocusHandle,
}

struct DismissTimer {
    instant_started: Instant,
    _task: Task<()>,
}

pub(crate) struct ToastLayer {
    active_toast: Option<ActiveToast>,
    duration_remaining: Option<Duration>,
    dismiss_timer: Option<DismissTimer>,
}

impl Default for ToastLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastLayer {
    pub(crate) const fn new() -> Self {
        Self { active_toast: None, duration_remaining: None, dismiss_timer: None }
    }

    pub(crate) fn toggle_toast<V>(&mut self, cx: &mut Context<Self>, new_toast: Entity<V>)
    where
        V: ToastView,
    {
        if let Some(active_toast) = &self.active_toast {
            let show_new = active_toast.id != new_toast.entity_id();
            self.hide_toast(cx);
            if !show_new {
                return;
            }
        }
        self.show_toast(new_toast, cx);
    }

    fn show_toast<V>(&mut self, new_toast: Entity<V>, cx: &mut Context<Self>)
    where
        V: ToastView,
    {
        let action = new_toast.read(cx).action();
        let auto_dismiss = new_toast.read(cx).auto_dismiss();
        let focus_handle = cx.focus_handle();

        self.active_toast = Some(ActiveToast {
            _subscriptions: [cx.subscribe(&new_toast, |this, _, _: &DismissEvent, cx| {
                this.hide_toast(cx);
            })],
            id: new_toast.entity_id(),
            toast: Box::new(new_toast),
            action,
            focus_handle,
        });

        if auto_dismiss {
            self.start_dismiss_timer(DEFAULT_TOAST_DURATION, cx);
        }

        cx.notify();
    }

    fn hide_toast(&mut self, cx: &mut Context<Self>) {
        self.active_toast.take();
        cx.notify();
    }

    fn pause_dismiss_timer(&mut self) {
        let Some(dismiss_timer) = self.dismiss_timer.take() else {
            return;
        };
        let Some(duration_remaining) = self.duration_remaining.as_mut() else {
            return;
        };
        *duration_remaining = duration_remaining.saturating_sub(dismiss_timer.instant_started.elapsed());
        if *duration_remaining < MINIMUM_RESUME_DURATION {
            *duration_remaining = MINIMUM_RESUME_DURATION;
        }
    }

    /// Starts a timer to automatically dismiss the toast after the specified duration.
    fn start_dismiss_timer(&mut self, duration: Duration, cx: &mut Context<Self>) {
        self.clear_dismiss_timer(cx);

        let instant_started = Instant::now();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;

            if let Some(this) = this.upgrade() {
                this.update(cx, ToastLayer::hide_toast);
            }
        });

        self.duration_remaining = Some(duration);
        self.dismiss_timer = Some(DismissTimer { instant_started, _task: task });
        cx.notify();
    }

    /// Restarts the dismiss timer with a new duration.
    fn restart_dismiss_timer(&mut self, cx: &mut Context<Self>) {
        let Some(duration) = self.duration_remaining else {
            return;
        };
        self.start_dismiss_timer(duration, cx);
    }

    /// Clears the dismiss timer if one exists.
    fn clear_dismiss_timer(&mut self, cx: &mut Context<Self>) {
        self.dismiss_timer.take();
        cx.notify();
    }
}

impl Render for ToastLayer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(active_toast) = &self.active_toast else {
            return div();
        };

        div().absolute().size_full().bottom_0().left_0().child(
            v_flex()
                .id(("toast-layer-container", active_toast.id))
                .absolute()
                .w_full()
                .bottom(px(0.))
                .flex()
                .flex_col()
                .items_center()
                .track_focus(&active_toast.focus_handle)
                .child(
                    h_flex()
                        .id("active-toast-container")
                        .occlude()
                        .on_hover(cx.listener(|this, hover_start, _window, cx| {
                            if *hover_start {
                                this.pause_dismiss_timer();
                            } else {
                                this.restart_dismiss_timer(cx);
                            }
                            cx.stop_propagation();
                        }))
                        .on_click(|_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(|this, _, _, cx| {
                                this.hide_toast(cx);
                            }),
                        )
                        .child(active_toast.toast.view()),
                )
                .animate_in(AnimationDirection::FromBottom, true),
        )
    }
}
