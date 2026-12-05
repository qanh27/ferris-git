//! Icons the app draws, embedded in the binary. Only the Lucide icons we use
//! are included; gpui-kit's default set stays available for its components.

use std::borrow::Cow;

use gpui_kit::assets::{Assets, IconName, icon_assets};
use gpui_kit::{AssetSource, Result, SharedString, Styled, Svg, svg};

icon_assets!(pub(crate) AppIcons, [
    GitCommitHorizontal,
    ArrowDownToLine,
    ArrowUpFromLine,
    RefreshCw,
    GitBranch,
    GitMerge,
    Archive,
    GitFork,
    SquareTerminal,
    SquareCode,
    FolderOpen,
    FileDiff,
    Clock,
    ArchiveRestore,
    Search,
    Settings,
    Check,
    ChevronDown,
    ChevronRight,
]);

/// Our icons first, then gpui-kit's defaults.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match AppIcons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut all = AppIcons.list(path)?;
        all.extend(Assets.list(path)?);
        Ok(all)
    }
}

/// A line icon at `size` px; colour it with `.text_color(..)`.
pub fn icon(name: IconName, size: f32) -> Svg {
    svg().path(name.path()).size(gpui_kit::px(size)).flex_none()
}
