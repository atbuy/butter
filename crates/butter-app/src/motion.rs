//! Whether the interface animates: the Motion setting, and when that leaves
//! it to the desktop, the desktop's preference for reduced motion, followed
//! live. gpui's animations, Butter's and the toolkit's, all honour the
//! result, settling on their last frame at once.

use gpui::{App, Global};

use crate::settings::Motion;

#[derive(Default)]
struct State {
    setting: Motion,
    /// Whether the desktop asks for less motion, as last read.
    desktop_reduces: bool,
}

impl Global for State {}

/// Applies `setting`, and starts following the desktop's preference.
pub fn init(setting: Motion, cx: &mut App) {
    cx.set_global(State {
        setting,
        desktop_reduces: false,
    });
    apply(cx);
    // Tests don't depend on the desktop they run on.
    if !cfg!(test) {
        desktop::watch(cx);
    }
}

/// Changes the setting.
pub fn set(setting: Motion, cx: &mut App) {
    cx.default_global::<State>().setting = setting;
    apply(cx);
}

fn set_desktop(reduces: bool, cx: &mut App) {
    if let Some(state) = cx.try_global::<State>()
        && state.desktop_reduces == reduces
    {
        return;
    }
    cx.default_global::<State>().desktop_reduces = reduces;
    apply(cx);
}

fn apply(cx: &mut App) {
    let Some(state) = cx.try_global::<State>() else {
        return;
    };
    let reduce = match state.setting {
        Motion::System => state.desktop_reduces,
        Motion::Reduced => true,
        Motion::Full => false,
    };
    cx.set_reduce_motion(reduce);
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod desktop {
    use ashpd::desktop::settings::{ReducedMotion, Settings};
    use futures_util::StreamExt as _;
    use gpui::App;

    /// The portal's own key, then GNOME's and KDE's, for desktops whose
    /// portal doesn't offer it yet.
    const APPEARANCE: (&str, &str) = ("org.freedesktop.appearance", "reduced-motion");
    const GNOME: (&str, &str) = ("org.gnome.desktop.interface", "enable-animations");
    const KDE: (&str, &str) = ("org.kde.kdeglobals.KDE", "AnimationDurationFactor");

    pub(super) fn watch(cx: &mut App) {
        cx.spawn(async move |cx| {
            let Ok(portal) = Settings::new().await else {
                return;
            };
            let reduces = reads_reduced(&portal).await;
            cx.update(|cx| super::set_desktop(reduces, cx));
            let Ok(mut changes) = portal.receive_setting_changed().await else {
                return;
            };
            while let Some(change) = changes.next().await {
                let key = (change.namespace(), change.key());
                if [APPEARANCE, GNOME, KDE].contains(&key) {
                    let reduces = reads_reduced(&portal).await;
                    cx.update(|cx| super::set_desktop(reduces, cx));
                }
            }
        })
        .detach();
    }

    async fn reads_reduced(portal: &Settings) -> bool {
        if let Ok(motion) = portal.reduced_motion().await {
            return motion == ReducedMotion::ReducedMotion;
        }
        if let Ok(animate) = portal.read::<bool>(GNOME.0, GNOME.1).await {
            return !animate;
        }
        if let Ok(factor) = portal.read::<f64>(KDE.0, KDE.1).await {
            return factor <= 0.0;
        }
        false
    }
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
mod desktop {
    pub(super) fn watch(_: &mut gpui::App) {}
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn the_setting_overrides_the_desktop(cx: &mut TestAppContext) {
        cx.update(|cx| {
            init(Motion::System, cx);
            assert!(!cx.reduce_motion());
            set_desktop(true, cx);
            assert!(cx.reduce_motion(), "System follows the desktop");
            set(Motion::Full, cx);
            assert!(!cx.reduce_motion());
            set(Motion::Reduced, cx);
            set_desktop(false, cx);
            assert!(cx.reduce_motion());
            set(Motion::System, cx);
            assert!(!cx.reduce_motion());
        });
    }
}
