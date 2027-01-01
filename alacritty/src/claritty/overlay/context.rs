//! Context rows: where the commands below run, whenever that changed.
//!
//! The shell integration leaves an empty row above the prompt if the directory, the git branch, the
//! host or something in the environment differs from the last prompt. This layer shows chips on it:
//! the host if it is another one, the directory, the branch, and [badges] for the environment,
//! followed by what changed.
//!
//! The shell decides whether there is a row. What is on it is what the terminal knows about the
//! block below, so the two cannot get out of step: a row that is not empty or not marked gets no
//! chips.
//!
//! Like the decorations of [blocks](super::blocks), chips are painted in egui's background order.
//! The one for the directory has no box and is a [link](super::links): this layer only says where it is, with
//! [`OverlayLayer::directory_at`].

use std::ops::Range;
use std::sync::Arc;

use egui::{Color32, Id, LayerId, Order, Painter, Rect, pos2, vec2};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::blocks::{Block, ContextChange, ScopeChange};
use alacritty_terminal::term::scopes::Scope;
use alacritty_terminal::term::{Term, TermMode};
use claritty_core::{
    BlockId, EnvironmentKey, RowKind, ScopeKind, ScopeReason, ShellEnvironment, glob,
};
use claritty_store::local_hostname;

use crate::claritty::overlay::blocks::{CHIP_GAP, Look, text_end};
use crate::claritty::overlay::history::{elide_end, elide_start};
use crate::claritty::overlay::icons::Icon;
use crate::claritty::overlay::links::{abbreviate_home, is_local};
use crate::claritty::overlay::{
    ChipDirectory, FrameInfo, GridPress, OverlayAction, OverlayLayer, Theme,
};
use crate::config::UiConfig;
use crate::event::EventProxy;

/// Characters of the directory that are always shown.
const MIN_DIRECTORY_CHARS: usize = 12;

/// Longest text of the other chips, in characters.
const MAX_CHIP_CHARS: usize = 40;

/// Names of Nix shells that do not say anything.
const GENERIC_NIX_NAMES: [&str; 4] = ["nix-shell", "nix-shell-env", "shell", "interactive"];

/// Something active in the environment of a shell. The [status bar](super::status_bar) shows the
/// same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub label: &'static str,
    /// Empty if the label says it all.
    pub value: String,
    /// Commands may do some damage there.
    pub warn: bool,
}

impl Badge {
    fn text(&self) -> String {
        if self.value.is_empty() {
            self.label.into()
        } else {
            format!("{} {}", self.label, self.value)
        }
    }
}

/// What is active in an environment, most important first. Kubernetes contexts that match one of
/// `warn_contexts` get a warning.
pub fn badges(environment: &ShellEnvironment, warn_contexts: &[String]) -> Vec<Badge> {
    use EnvironmentKey as Key;

    let get = |key| environment.get(key);
    let mut badges = Vec::new();
    let mut push =
        |label, value: &str, warn| badges.push(Badge { label, value: value.into(), warn });

    if get(Key::NixShell).is_some() {
        let name = get(Key::NixName).map(|name| name.strip_suffix("-env").unwrap_or(name));
        let name = name.filter(|name| !GENERIC_NIX_NAMES.contains(name));
        push("nix", name.unwrap_or("dev shell"), false);
    } else if get(Key::Direnv).is_some() {
        push("direnv", "", false);
    }
    if let Some(context) = get(Key::KubeContext) {
        let warn = warn_contexts.iter().any(|pattern| glob(pattern, context));
        match get(Key::KubeNamespace) {
            Some(namespace) => push("k8s", &format!("{context}/{namespace}"), warn),
            None => push("k8s", context, warn),
        }
    }
    for (key, label) in [
        (Key::AwsProfile, "aws"),
        (Key::AwsVault, "aws-vault"),
        (Key::OpenStackCloud, "openstack"),
        (Key::GoogleCloud, "gcp"),
        (Key::AzureSubscription, "azure"),
        (Key::VirtualEnv, "venv"),
        (Key::CondaEnv, "conda"),
    ] {
        // aws-vault sets the profile as well in some versions.
        let known = key == Key::AwsVault && get(Key::AwsVault) == get(Key::AwsProfile);
        if let Some(value) = get(key).filter(|_| !known) {
            push(label, value, false);
        }
    }
    badges
}

/// What a scope is called in a sentence.
fn scope_name(scope: &Scope) -> String {
    let target = &scope.target;
    let label = match scope.kind {
        ScopeKind::Ssh => target.host.clone().unwrap_or_else(|| target.label(scope.kind)),
        kind => target.label(kind),
    };
    let label = elide_end(&label, MAX_CHIP_CHARS);
    let (before, unknown) = match scope.kind {
        ScopeKind::Shell => ("", "shell"),
        // Its name is on the row, or it has none.
        ScopeKind::Nix => return "nix shell".into(),
        ScopeKind::Ssh => ("", "host"),
        ScopeKind::Sudo | ScopeKind::Su => ("shell of ", "shell of another user"),
        ScopeKind::Kube => ("pod ", "pod"),
        ScopeKind::Docker => ("container ", "container"),
    };
    if label.is_empty() { unknown.into() } else { format!("{before}{label}") }
}

/// What happened to the shells inside of shells.
fn scope_reason(change: ScopeChange, scope: Option<&Scope>) -> String {
    let name = scope.map_or_else(|| "shell".into(), scope_name);
    let end = scope.and_then(|scope| scope.end).map(|end| end.reason);
    match (change, end) {
        (ScopeChange::Entered(_), _) if scope.is_some_and(|scope| scope.kind == ScopeKind::Ssh) => {
            format!("connected to {name}")
        },
        (ScopeChange::Entered(_), _) => format!("entered {name}"),
        (ScopeChange::Left(_), Some(ScopeReason::Lost)) => format!("connection lost: {name}"),
        (ScopeChange::Left(_), Some(ScopeReason::Failed)) => format!("connection failed: {name}"),
        (ScopeChange::Left(_), Some(ScopeReason::Signal)) => format!("left {name}, killed"),
        (ScopeChange::Left(_), _) => format!("left {name}"),
    }
}

/// What a change is called.
fn reason<T>(change: ContextChange, term: &Term<T>) -> String {
    use EnvironmentKey as Key;

    let text = match change {
        ContextChange::Scope(change) => {
            let (ScopeChange::Entered(id) | ScopeChange::Left(id)) = change;
            let scope = term.scope(id);
            // Nobody was there if the connection failed.
            let is_production = scope.is_some_and(|scope| {
                let is_failed = scope.end.is_some_and(|end| end.reason == ScopeReason::Failed);
                !is_failed && term.scope_production(scope).is_some()
            });
            let after = if is_production { " · production" } else { "" };
            return scope_reason(change, scope) + after;
        },
        ContextChange::Host => "host changed",
        ContextChange::Directory => "directory changed",
        ContextChange::Branch => "branch changed",
        ContextChange::Environment(key) => match key {
            Key::NixShell | Key::NixName => "nix shell changed",
            Key::Direnv => "direnv changed",
            Key::KubeContext | Key::Kubeconfig => "kubernetes context changed",
            Key::KubeNamespace => "kubernetes namespace changed",
            Key::AwsProfile | Key::AwsVault => "aws profile changed",
            Key::OpenStackCloud => "openstack cloud changed",
            Key::GoogleCloud => "google cloud project changed",
            Key::AzureSubscription => "azure subscription changed",
            Key::VirtualEnv | Key::CondaEnv => "python environment changed",
        },
    };
    text.into()
}

/// A context row in the viewport.
#[derive(Debug, Clone, PartialEq)]
struct ContextRow {
    id: BlockId,
    /// Viewport line.
    line: usize,
    /// Where the block runs, if not on this machine.
    host: Option<String>,
    directory: Option<String>,
    environment: Arc<ShellEnvironment>,
    /// Commands below run in production.
    is_production: bool,
    /// Why it is there, in words.
    change: Option<String>,
}

#[derive(Debug, Default)]
pub struct ContextLayer {
    enabled: bool,
    local_host: Option<String>,
    home: Option<String>,
    warn_contexts: Vec<String>,

    rows: Vec<ContextRow>,

    /// Where the chips with directories were drawn in the last frame, from left to right.
    directories: Vec<(BlockId, egui::Rangef)>,
}

impl ContextLayer {
    pub fn new(config: &UiConfig) -> Self {
        Self {
            enabled: config.blocks.enabled,
            local_host: local_hostname(),
            home: home::home_dir().and_then(|home| home.into_os_string().into_string().ok()),
            warn_contexts: config.status_bar.warn_contexts.clone(),
            ..Self::default()
        }
    }

    /// Copy what is in the viewport out of the terminal.
    fn update<T>(&mut self, term: &Term<T>) {
        self.rows.clear();
        let mode = *term.mode();
        if !self.enabled || mode.contains(TermMode::ALT_SCREEN) {
            return;
        }

        let top = Line(-(term.grid().display_offset() as i32));
        let bottom = top + term.screen_lines() - 1;
        for (line, mark) in term.row_marks(top, bottom) {
            // Something may have been printed there since.
            if mark.kind != RowKind::Context || text_end(&term.grid()[line]) > 0 {
                continue;
            }
            // The cursor of the vi mode would be hidden.
            if mode.contains(TermMode::VI) && term.vi_mode_cursor.point.line == line {
                continue;
            }
            let Some(block) = term.block(mark.block) else { continue };
            self.rows.push(self.row(term, block, (line - top).0 as usize));
        }
    }

    fn row<T>(&self, term: &Term<T>, block: &Block, line: usize) -> ContextRow {
        let host = block.host.as_deref();
        let host = host.filter(|_| !is_local(host, self.local_host.as_deref()));
        ContextRow {
            id: block.id,
            line,
            host: host.map(Into::into),
            directory: block.cwd.as_ref().and_then(|cwd| Some(cwd.to_str()?.to_owned())),
            environment: block.environment.clone(),
            is_production: block.flags.is_production,
            change: block.context_change.map(|change| reason(change, term)),
        }
    }

    /// Draw a row, and return where the directory is.
    fn draw(
        &self,
        painter: &Painter,
        look: &Look,
        frame: &FrameInfo,
        row: &ContextRow,
    ) -> Option<egui::Rangef> {
        let mut space = frame.span_rect(row.line, 0, frame.columns);
        space.min.x = space.min.x.max(look.stripe(frame, row.line).max.x + 2.);
        space.max.x = space.max.x.min(look.right);

        // The mark of Claritty is in front.
        let theme = &frame.theme;
        let mark = Icon::Triangle.size(look.chip_height);
        let min = pos2(space.min.x + CHIP_GAP, space.center().y - mark.y / 2.);
        let mark = Rect::from_min_size(min, mark);
        if mark.max.x < space.max.x {
            let width = (mark.height() * 0.08).max(1.);
            Icon::Triangle.paint_with(painter, mark, theme.secondary, theme.command, width);
            // A directory has padding of its own, the box of a host starts right there.
            space.min.x = mark.max.x + if row.host.is_some() { CHIP_GAP } else { 0. };
        }

        // The home directory of another host is not known.
        let home = self.home.as_deref().filter(|_| row.host.is_none());
        let directory = row.directory.as_deref().map(|directory| abbreviate_home(directory, home));
        let chip = |label: &Label, text: &str| look.chip(painter, text, label.color, label.border);

        // The directory gets the space the others leave.
        let labels = labels(row, look, &frame.theme, &self.warn_contexts);
        let mut chips: Vec<_> = labels.iter().map(|label| chip(label, &label.text)).collect();
        let index = usize::from(row.host.is_some());
        if let Some(directory) = directory {
            let others: f32 = chips.iter().map(|chip| chip.width() + CHIP_GAP).sum();
            let plain = |text: &str| look.plain(painter, text, &frame.theme);
            let mut chip = plain(&directory);
            let chars = directory.chars().count();
            let padding = 2. * look.chip_padding;
            let char_width = (chip.width() - padding) / chars.max(1) as f32;
            let available = ((space.width() - others - padding) / char_width).floor().max(0.);
            let max = (available as usize).max(MIN_DIRECTORY_CHARS);
            if max < chars {
                chip = plain(&elide_start(&directory, max));
            }
            chips.insert(index, chip);
        }

        let mut x = space.min.x;
        let mut found = None;
        for (i, chip) in chips.iter().enumerate() {
            if x + chip.width() > space.max.x {
                return found;
            }
            let min = pos2(x, space.center().y - look.chip_height / 2.);
            let rect = Rect::from_min_size(min, vec2(chip.width(), look.chip_height));
            chip.draw(painter, look, rect);
            if i == index && row.directory.is_some() {
                found = Some(rect.x_range());
            }
            x = rect.max.x + CHIP_GAP;
        }

        if let Some(change) = &row.change {
            let galley = painter.layout_no_wrap(change.clone(), look.font.clone(), look.dim);
            if x + CHIP_GAP + galley.size().x <= space.max.x {
                let y = space.center().y - galley.size().y / 2.;
                painter.galley(pos2(x + CHIP_GAP, y), galley, look.dim);
            }
        }
        found
    }

    /// The row with a cell, and the columns of the directory on it.
    fn directory_columns(
        &self,
        cell: Point<usize>,
        frame: &FrameInfo,
    ) -> Option<(&ContextRow, Range<usize>)> {
        let row = self.rows.iter().find(|row| row.line == cell.line)?;
        let (_, range) = self.directories.iter().find(|(id, _)| *id == row.id)?;
        let inside = |column: &usize| {
            let center = frame.cell_rect(Point::new(cell.line, Column(*column))).center();
            range.contains(center.x)
        };
        let start = (0..frame.columns).find(inside)?;
        let end = (start..frame.columns).take_while(inside).last()? + 1;
        (start..end).contains(&cell.column.0).then_some((row, start..end))
    }
}

/// The text and colors of a chip.
struct Label {
    text: String,
    color: Color32,
    border: Color32,
}

/// Everything there is to show but the directory, which goes behind the host.
fn labels(row: &ContextRow, look: &Look, theme: &Theme, warn_contexts: &[String]) -> Vec<Label> {
    let label = |text: &str, color, border| {
        let mut text: String = text.chars().take(MAX_CHIP_CHARS + 1).collect();
        if text.chars().count() > MAX_CHIP_CHARS {
            text = text.chars().take(MAX_CHIP_CHARS - 1).chain(['…']).collect();
        }
        Label { text, color, border }
    };
    let mut labels = Vec::new();
    if let Some(host) = &row.host {
        let border = if row.is_production { theme.red() } else { theme.yellow() };
        labels.push(label(host, look.text, border));
    }
    if let Some(branch) = &row.environment.branch {
        labels.push(label(branch, look.running, look.running_border));
    }
    for badge in badges(&row.environment, warn_contexts) {
        let (color, border) = if row.is_production && row.host.is_none() && badge.label == "k8s" {
            (theme.failure, theme.red())
        } else if badge.warn {
            (theme.yellow(), theme.yellow())
        } else {
            (look.dim, look.border)
        };
        labels.push(label(&badge.text(), color, border));
    }
    labels
}

impl OverlayLayer for ContextLayer {
    fn prepare(&mut self, terminal: &Term<EventProxy>, _frame: &FrameInfo) {
        self.update(terminal);
    }

    fn visible(&self) -> bool {
        !self.rows.is_empty()
    }

    fn ui(&mut self, ctx: &egui::Context, frame: &FrameInfo, _actions: &mut Vec<OverlayAction>) {
        let look = Look::new(frame);
        let layer = LayerId::new(Order::Background, Id::unique("claritty-context"));
        let painter = ctx.layer_painter(layer);
        let directories = self
            .rows
            .iter()
            .filter_map(|row| Some((row.id, self.draw(&painter, &look, frame, row)?)))
            .collect();
        self.directories = directories;
    }

    fn covers(&self, cell: Point<usize>) -> bool {
        self.rows.iter().any(|row| row.line == cell.line)
    }

    fn directory_at(&self, cell: Point<usize>, frame: &FrameInfo) -> Option<ChipDirectory> {
        let (row, columns) = self.directory_columns(cell, frame)?;
        let path = row.directory.clone().filter(|_| row.host.is_none())?;
        Some(ChipDirectory { path, columns })
    }

    fn on_grid_click(&mut self, _click: &GridPress, _actions: &mut Vec<OverlayAction>) -> bool {
        // There is no text on these rows, so nothing would happen anyway. The links want it.
        false
    }

    fn config_changed(&mut self, config: &UiConfig) {
        self.enabled = config.blocks.enabled;
        self.warn_contexts.clone_from(&config.status_bar.warn_contexts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    use crate::display::SizeInfo;

    const ROW: &str = "\x1b]133;P;k=c\x07\r\n\x1b]133;A\x07$ \x1b]133;B\x07";

    fn terminal(lines: usize, input: &str) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &TermSize::new(40, lines), VoidListener);
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(&mut term, input.as_bytes());
        term
    }

    fn layer(term: &Term<VoidListener>) -> ContextLayer {
        let mut layer = ContextLayer {
            enabled: true,
            local_host: Some("here".into()),
            home: Some("/home/me".into()),
            ..Default::default()
        };
        layer.update(term);
        layer
    }

    fn environment(facts: &str) -> String {
        format!("\x1b]133;P;k=e;env={facts}\x07")
    }

    #[test]
    fn rows_show_the_block_below() {
        let run = "\x1b]133;C\x07\x1b]133;D;0\x07";
        let input = [
            "\x1b]7;file://here/home/me/src\x07",
            &environment("branch=main&aws=x"),
            ROW,
            run,
            "\x1b]7;file://there/srv\x07",
            &environment("branch=other"),
            ROW,
        ];
        let term = terminal(10, &input.concat());
        let layer = layer(&term);
        let rows: Vec<_> = layer
            .rows
            .iter()
            .map(|row| {
                let branch = row.environment.branch.as_deref();
                (row.host.as_deref(), row.directory.as_deref(), branch, row.change.as_deref())
            })
            .collect();
        assert_eq!(
            rows,
            [
                (None, Some("/home/me/src"), Some("main"), None),
                (Some("there"), Some("/srv"), Some("other"), Some("host changed")),
            ]
        );
        assert!(layer.covers(Point::new(0, Column(30))));
        assert!(!layer.covers(Point::new(1, Column(0))));
    }

    #[test]
    fn scopes_in_words() {
        let mark = |what: &str| format!("\x1b]133;P;k=scope;{what}\x07");
        // What the first row in the scope says, and the one after it.
        let texts = |facts: &str, reason: &str| {
            let input = [
                &mark("here=id=r"),
                "\x1b]133;A\x07$ \x1b]133;B\x07\r\n\x1b]133;C\x07",
                &mark(&format!("enter=id=a&{facts}")),
                &mark("here=id=A"),
                ROW,
                "\r\n",
                &mark(&format!("exit=id=a&status=1&reason={reason}")),
                "\x1b]133;D;1\x07",
                ROW,
            ];
            let rows = layer(&terminal(20, &input.concat())).rows;
            let texts: Vec<_> = rows.into_iter().map(|row| row.change.unwrap()).collect();
            texts.join(" / ")
        };
        for (facts, reason, expected) in [
            ("kind=nix&name=ops", "exit", "entered nix shell / left nix shell"),
            ("kind=ssh&host=jump-1&user=me", "exit", "connected to jump-1 / left jump-1"),
            ("kind=ssh&host=jump-1", "lost", "connected to jump-1 / connection lost: jump-1"),
            ("kind=ssh&host=jump-1", "failed", "connected to jump-1 / connection failed: jump-1"),
            ("kind=shell&name=bash", "signal", "entered bash / left bash, killed"),
            ("kind=sudo&user=root", "exit", "entered shell of root / left shell of root"),
            ("kind=kube&pod=web-0", "unknown", "entered pod web-0 / left pod web-0"),
            ("kind=docker", "exit", "entered container / left container"),
        ] {
            assert_eq!(texts(facts, reason), expected);
        }
    }

    #[test]
    fn no_chips_without_an_empty_row() {
        assert!(layer(&terminal(10, "\x1b]133;A\x07$ \x1b]133;B\x07")).rows.is_empty());
        assert_eq!(layer(&terminal(10, ROW)).rows.len(), 1);

        // Something was printed over it, or the screen is used by a program.
        assert!(layer(&terminal(10, &format!("{ROW}\x1b[Hx"))).rows.is_empty());
        assert!(layer(&terminal(10, &format!("{ROW}\x1b[?1049h"))).rows.is_empty());

        let mut layer = layer(&terminal(10, ROW));
        layer.enabled = false;
        layer.update(&terminal(10, ROW));
        assert!(!layer.visible());
    }

    #[test]
    fn the_directory_is_a_link() {
        let term = terminal(10, &format!("\x1b]7;file://here/tmp\x07{ROW}"));
        let mut layer = layer(&term);
        let size = SizeInfo::new(400., 200., 10., 20., 0., 0., false);
        let frame = FrameInfo::new(&size, 1., 0, Theme::default());
        let at = |layer: &ContextLayer, line, column| {
            layer.directory_at(Point::new(line, Column(column)), &frame)
        };
        assert_eq!(at(&layer, 0, 2), None);

        layer.directories = vec![(layer.rows[0].id, egui::Rangef::new(4., 58.))];
        let directory = ChipDirectory { path: "/tmp".into(), columns: 0..6 };
        assert_eq!(at(&layer, 0, 0), Some(directory.clone()));
        assert_eq!(at(&layer, 0, 5), Some(directory));
        assert_eq!(at(&layer, 0, 6), None);
        assert_eq!(at(&layer, 1, 2), None);

        layer.rows[0].host = Some("there".into());
        assert_eq!(at(&layer, 0, 2), None);
    }

    #[test]
    fn badges_of_an_environment() {
        let texts = |facts: &str| -> Vec<_> {
            let term = terminal(3, &environment(facts));
            let warn_contexts = UiConfig::default().status_bar.warn_contexts;
            let badges = badges(term.shell_environment(), &warn_contexts);
            badges.into_iter().map(|badge| (badge.text(), badge.warn)).collect()
        };
        let badge = |text: &str, warn| (text.to_owned(), warn);

        assert_eq!(texts("branch=main&kubeconfig=1"), []);
        assert_eq!(
            texts("nix=impure&nix_name=nix-shell-env&direnv=/x"),
            [badge("nix dev shell", false)]
        );
        assert_eq!(texts("nix=pure&nix_name=tools-env"), [badge("nix tools", false)]);
        assert_eq!(texts("direnv=/x"), [badge("direnv", false)]);
        assert_eq!(
            texts("kube=eu-prod-1&kube_ns=web&os_cloud=lab"),
            [badge("k8s eu-prod-1/web", true), badge("openstack lab", false),]
        );
        assert_eq!(texts("kube=EU-PRD"), [badge("k8s EU-PRD", true)]);
        assert_eq!(texts("kube=staging&kube_ns=prod"), [badge("k8s staging/prod", false)]);
        assert_eq!(texts("aws=a&aws_vault=a"), [badge("aws a", false)]);
    }
}
