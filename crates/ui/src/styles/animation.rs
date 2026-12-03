use std::time::Duration;

use gpui::AnimationElement;
use gpui::AnimationExt as _;
use gpui::Element;
use gpui::ElementId;
use gpui::Styled;
use gpui::ease_out_quint;
use gpui::px;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum AnimationDuration {
    Fast = 150,
}

impl AnimationDuration {
    const fn duration(self) -> Duration {
        Duration::from_millis(self as u64)
    }
}

impl From<AnimationDuration> for Duration {
    fn from(val: AnimationDuration) -> Self {
        val.duration()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnimationDirection {
    FromBottom,
    FromLeft,
    FromRight,
    FromTop,
}

pub trait DefaultAnimations: Styled + Sized + Element {
    fn animate_in(self, animation_type: AnimationDirection, fade_in: bool) -> AnimationElement<Self> {
        let animation_name = match animation_type {
            AnimationDirection::FromBottom => "animate_from_bottom",
            AnimationDirection::FromLeft => "animate_from_left",
            AnimationDirection::FromRight => "animate_from_right",
            AnimationDirection::FromTop => "animate_from_top",
        };

        let animation_id = self.id().map_or_else(|| ElementId::from(animation_name), |id| (id, animation_name).into());

        self.with_animation(
            animation_id,
            gpui::Animation::new(AnimationDuration::Fast.into()).with_easing(ease_out_quint()),
            move |mut this, delta| {
                let start_opacity = 0.4;
                let start_pos = 0.0;
                let end_pos = 40.0;

                if fade_in {
                    this = this.opacity(start_opacity + delta * (1.0 - start_opacity));
                }

                match animation_type {
                    AnimationDirection::FromBottom => this.bottom(px(start_pos + delta * (end_pos - start_pos))),
                    AnimationDirection::FromLeft => this.left(px(start_pos + delta * (end_pos - start_pos))),
                    AnimationDirection::FromRight => this.right(px(start_pos + delta * (end_pos - start_pos))),
                    AnimationDirection::FromTop => this.top(px(start_pos + delta * (end_pos - start_pos))),
                }
            },
        )
    }
}

impl<E: Styled + Element> DefaultAnimations for E {}
