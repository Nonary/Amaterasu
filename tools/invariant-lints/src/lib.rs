#![feature(rustc_private)]
extern crate rustc_ast;
extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;

use clippy_utils::{
    diagnostics::{span_lint_and_help, span_lint_hir_and_then},
    is_in_test,
};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    Body, Expr, ExprKind, HirId, MatchSource, QPath, StmtKind,
    attrs::{AttributeKind, CfgEntry},
};
use rustc_lint::{LateContext, LateLintPass, LintStore};
use rustc_middle::ty;
use rustc_session::{Session, declare_lint, declare_lint_pass};
use rustc_span::{Span, sym};
use std::collections::HashMap;
use streaming_host_network_reporting::{Classification, ReasonCode};

dylint_linting::dylint_library!();
declare_lint! {
    /// Critical reasons must only describe genuinely critical requirements.
    pub VIBESHINE_CRITICAL_FAILURE, Warn,
    "critical failure reasons require review of the requirement and safe fallbacks"
}
declare_lint! {
    /// Conditional feature disablement must reach a Logging SDK warning.
    pub VIBESHINE_FEATURE_WITHOUT_WARNING, Warn,
    "a conditional feature disablement can complete without an SDK warning"
}
declare_lint! {
    /// Do not implicitly abandon preparation after reporting untested critical fallback evidence.
    pub VIBESHINE_UNRESOLVED_CRITICAL_PROPAGATION, Warn,
    "implicit error propagation after a critical assessment with an untested fallback"
}
declare_lint_pass!(Invariants => [
    VIBESHINE_CRITICAL_FAILURE,
    VIBESHINE_FEATURE_WITHOUT_WARNING,
    VIBESHINE_UNRESOLVED_CRITICAL_PROPAGATION
]);

#[unsafe(no_mangle)]
pub fn register_lints(_: &Session, store: &mut LintStore) {
    store.register_lints(&[
        VIBESHINE_CRITICAL_FAILURE,
        VIBESHINE_FEATURE_WITHOUT_WARNING,
        VIBESHINE_UNRESOLVED_CRITICAL_PROPAGATION,
    ]);
    store.register_late_lint_pass(Box::new(|_| Box::new(Invariants)));
}

impl<'tcx> LateLintPass<'tcx> for Invariants {
    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        if in_test(cx, expr.hir_id) {
            return;
        }
        check_unresolved_critical_propagation(cx, expr);
        if let ExprKind::Path(ref path) = expr.kind
            && let Some(id) = cx.qpath_res(path, expr.hir_id).opt_def_id()
        {
            let id = if matches!(cx.tcx.def_kind(id), rustc_hir::def::DefKind::Ctor(..)) {
                cx.tcx.parent(id)
            } else {
                id
            };
            let critical_reason = is_critical_reason(cx, id);
            let critical_class = match_def_path(
                cx,
                id,
                &[
                    "streaming_host_network_reporting",
                    "registry",
                    "Classification",
                    "Critical",
                ],
            );
            // The registry macro also emits lookup tables. Report declarations
            // at the caller's Critical token, not at every generated lookup.
            if critical_reason
                && expr.span.from_expansion()
                && cx.tcx.crate_name(rustc_hir::def_id::LOCAL_CRATE).as_str()
                    == "streaming_host_network_reporting"
            {
                return;
            }
            if critical_reason || critical_class {
                let span = match path {
                    QPath::Resolved(_, path) => path
                        .segments
                        .last()
                        .map(|part| part.ident.span)
                        .unwrap_or(expr.span),
                    _ => expr.span,
                };
                span_lint_and_help(
                    cx,
                    VIBESHINE_CRITICAL_FAILURE,
                    span,
                    "critical failures must only be used when a verified requirement prevents this stream or delivery from continuing",
                    None,
                    "use a warning/local failure when a safe fallback exists; verify the registered reason, affected target and fallback exhaustion before requesting a terminal decision",
                );
            }
        }
    }

    fn check_body(&mut self, cx: &LateContext<'tcx>, body: &Body<'tcx>) {
        if in_test(cx, body.value.hir_id) {
            return;
        }
        let mut checker = FeatureCheck {
            cx,
            state: Flow::default(),
            depth: 0,
            missing: HashMap::new(),
        };
        checker.visit_expr(body.value);
        checker.finish_path();
        let mut missing = checker.missing.into_iter().collect::<Vec<_>>();
        missing.sort_by_key(|(_, span)| span.lo());
        for (id, span) in missing {
            span_lint_hir_and_then(
                cx,
                VIBESHINE_FEATURE_WITHOUT_WARNING,
                id,
                span,
                "this conditional feature disablement can complete without a Logging SDK warning",
                |diag| {
                    diag.help("log the unavailable feature, its cause and user-visible outcome on every disabling path; a warning in another branch or an uncalled closure does not count");
                },
            );
        }
    }
}

fn is_critical_reason(cx: &LateContext<'_>, id: rustc_hir::def_id::DefId) -> bool {
    match_def_path(
        cx,
        cx.tcx.parent(id),
        &["streaming_host_network_reporting", "registry", "ReasonCode"],
    ) && ReasonCode::ALL.iter().any(|reason| {
        reason.classification() == Classification::Critical
            && format!("{reason:?}") == cx.tcx.item_name(id).as_str()
    })
}

fn check_unresolved_critical_propagation<'tcx>(cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
    // The scrutinee of a desugared `?` is Try::branch(result).
    if let ExprKind::Match(branch, _, MatchSource::TryDesugar(_)) = expr.kind
        && let ExprKind::Call(_, [result]) = branch.kind
        && let ExprKind::MethodCall(_, _, [callback], _) = result.kind
        && let Some(method) = cx.typeck_results().type_dependent_def_id(result.hir_id)
        && cx.tcx.crate_name(method.krate).as_str() == "core"
        && cx.tcx.item_name(method).as_str() == "inspect_err"
        && let ExprKind::Closure(closure) = callback.kind
    {
        let mut evidence = UnresolvedEvidence {
            cx,
            critical: false,
            untested: false,
        };
        evidence.visit_expr(cx.tcx.hir_body(closure.body).value);
        if evidence.critical && evidence.untested {
            span_lint_and_help(
                cx,
                VIBESHINE_UNRESOLVED_CRITICAL_PROPAGATION,
                expr.span,
                "this error escapes preparation after reporting an untested fallback for a critical reason",
                None,
                "handle the error explicitly: try compatible fallbacks or record why the host must defer preparation",
            );
        }
    }
}

struct UnresolvedEvidence<'a, 'tcx> {
    cx: &'a LateContext<'tcx>,
    critical: bool,
    untested: bool,
}

impl<'tcx> Visitor<'tcx> for UnresolvedEvidence<'_, 'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if let ExprKind::Path(ref path) = expr.kind
            && let Some(id) = self.cx.qpath_res(path, expr.hir_id).opt_def_id()
        {
            let id = if matches!(self.cx.tcx.def_kind(id), rustc_hir::def::DefKind::Ctor(..)) {
                self.cx.tcx.parent(id)
            } else {
                id
            };
            self.critical |= is_critical_reason(self.cx, id);
            self.untested |= match_def_path(
                self.cx,
                id,
                &[
                    "streaming_host_services",
                    "policy",
                    "FallbackStatus",
                    "Untested",
                ],
            );
        }
        intravisit::walk_expr(self, expr);
    }
}

#[derive(Clone)]
struct Flow {
    logged: bool,
    alive: bool,
    pending: HashMap<HirId, Span>,
}
impl Default for Flow {
    fn default() -> Self {
        Self {
            logged: false,
            alive: true,
            pending: HashMap::new(),
        }
    }
}
impl Flow {
    fn join(mut self, other: Self) -> Self {
        if !self.alive {
            return other;
        }
        if !other.alive {
            return self;
        }
        self.logged &= other.logged;
        self.pending.extend(other.pending);
        self
    }
}
struct FeatureCheck<'a, 'tcx> {
    cx: &'a LateContext<'tcx>,
    state: Flow,
    depth: usize,
    missing: HashMap<HirId, Span>,
}
impl FeatureCheck<'_, '_> {
    fn finish_path(&mut self) {
        self.missing.extend(self.state.pending.drain());
    }
    fn disabled(&mut self, expr: &Expr<'_>) {
        if self.depth > 0 && !self.state.logged {
            self.state.pending.insert(expr.hir_id, expr.span);
        }
    }
}
impl<'tcx> Visitor<'tcx> for FeatureCheck<'_, 'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if !self.state.alive {
            return;
        }
        match expr.kind {
            ExprKind::If(condition, yes, no) => {
                self.visit_expr(condition);
                let mut before = self.state.clone();
                // A diagnostic before an outer conditional may describe an
                // unrelated operation. Require one on the disabling path.
                if self.depth == 0 {
                    before.logged = false;
                }
                self.depth += 1;
                self.state = before.clone();
                self.visit_expr(yes);
                let yes = self.state.clone();
                self.state = before;
                if let Some(no) = no {
                    self.visit_expr(no);
                }
                self.state = yes.join(self.state.clone());
                self.depth -= 1;
            }
            ExprKind::Match(value, arms, _) => {
                self.visit_expr(value);
                let mut before = self.state.clone();
                if self.depth == 0 {
                    before.logged = false;
                }
                self.depth += 1;
                let mut joined = Flow {
                    alive: false,
                    ..Flow::default()
                };
                for arm in arms {
                    self.state = before.clone();
                    self.visit_expr(arm.body);
                    joined = joined.join(self.state.clone());
                }
                self.state = joined;
                self.depth -= 1;
            }
            ExprKind::Ret(value) | ExprKind::Break(_, value) => {
                if let Some(value) = value {
                    self.visit_expr(value);
                }
                self.finish_path();
                self.state.alive = false;
            }
            ExprKind::Continue(_) => {
                self.finish_path();
                self.state.alive = false;
            }
            ExprKind::Closure(_) => {} // constructing a closure does not log
            ExprKind::Loop(block, ..) => {
                let before = self.state.clone();
                self.visit_block(block);
                self.state = before.join(self.state.clone());
            }
            ExprKind::Binary(op, left, right)
                if matches!(
                    op.node,
                    rustc_hir::BinOpKind::And | rustc_hir::BinOpKind::Or
                ) =>
            {
                self.visit_expr(left);
                let skipped = self.state.clone();
                self.visit_expr(right);
                self.state = skipped.join(self.state.clone());
            }
            _ => {
                intravisit::walk_expr(self, expr);
                if is_disable(self.cx, expr) {
                    self.disabled(expr);
                }
                if is_warning(self.cx, expr) {
                    self.state.logged = true;
                    self.state.pending.clear();
                }
                if self.cx.typeck_results().expr_ty(expr).is_never() {
                    self.finish_path();
                    self.state.alive = false;
                }
            }
        }
    }
    fn visit_stmt(&mut self, stmt: &'tcx rustc_hir::Stmt<'tcx>) {
        match stmt.kind {
            StmtKind::Let(local) => {
                if let Some(init) = local.init {
                    self.visit_expr(init);
                }
                if let Some(otherwise) = local.els {
                    let success = self.state.clone();
                    self.visit_block(otherwise);
                    self.state = success.join(self.state.clone());
                }
            }
            StmtKind::Expr(expr) | StmtKind::Semi(expr) => self.visit_expr(expr),
            StmtKind::Item(_) => {}
        }
    }
}

fn is_disable(cx: &LateContext<'_>, expr: &Expr<'_>) -> bool {
    match expr.kind {
        ExprKind::Assign(target, value, _) => {
            let name = match target.kind {
                ExprKind::Field(_, name) => Some(name.name),
                ExprKind::Path(QPath::Resolved(_, path)) => {
                    path.segments.last().map(|part| part.ident.name)
                }
                _ => None,
            };
            let Some(name) = name else {
                return false;
            };
            let name = name.as_str();
            let off =
                name == "enabled" || name.ends_with("_enabled") || name.starts_with("enable_");
            let on = name == "disabled" || name.ends_with("_disabled");
            matches!(value.kind, ExprKind::Lit(lit) if matches!(lit.node, rustc_ast::LitKind::Bool(value) if (off && !value) || (on && value)))
        }
        ExprKind::MethodCall(method, receiver, args, _) => {
            let name = method.ident.name.as_str();
            if name == "disable" || name == "disable_feature" {
                return true;
            }
            if name == "set_enabled" && args.first().is_some_and(|arg| is_false(arg)) {
                return true;
            }
            // Typed encoder tuning is another representation of feature flags.
            name == "insert"
                && matches!(receiver.kind, ExprKind::Field(_, field) if field.name.as_str() == "tuning")
                && args.get(1).is_some_and(|arg| disabled_tuning(cx, arg))
        }
        _ => false,
    }
}
fn is_false(expr: &Expr<'_>) -> bool {
    matches!(expr.kind, ExprKind::Lit(lit) if matches!(lit.node, rustc_ast::LitKind::Bool(false)))
}
fn disabled_tuning(cx: &LateContext<'_>, expr: &Expr<'_>) -> bool {
    if let ExprKind::Call(callee, [arg]) = expr.kind
        && let ExprKind::Path(ref path) = callee.kind
        && let Some(id) = cx.qpath_res(path, callee.hir_id).opt_def_id()
    {
        let variant = if matches!(cx.tcx.def_kind(id), rustc_hir::def::DefKind::Ctor(..)) {
            cx.tcx.parent(id)
        } else {
            id
        };
        if match_def_path(
            cx,
            cx.tcx.parent(variant),
            &["streaming_host_sdk", "encoder", "TuningValue"],
        ) {
            return is_false(arg) || text_is_disabled(arg);
        }
    }
    false
}
fn text_is_disabled(expr: &Expr<'_>) -> bool {
    match expr.kind {
        ExprKind::Lit(lit) => {
            matches!(lit.node, rustc_ast::LitKind::Str(text, _) if matches!(text.as_str(), "disabled" | "off"))
        }
        ExprKind::MethodCall(method, receiver, _, _)
            if matches!(
                method.ident.name.as_str(),
                "into" | "to_owned" | "to_string"
            ) =>
        {
            text_is_disabled(receiver)
        }
        _ => false,
    }
}
fn is_warning(cx: &LateContext<'_>, expr: &Expr<'_>) -> bool {
    let id = match expr.kind {
        ExprKind::MethodCall(..) => cx.typeck_results().type_dependent_def_id(expr.hir_id),
        ExprKind::Call(callee, _) => match cx.typeck_results().expr_ty(callee).kind() {
            ty::FnDef(id, _) => Some(*id),
            _ => None,
        },
        _ => None,
    };
    let Some(id) = id else {
        return false;
    };
    let Some(impl_id) = cx.tcx.impl_of_assoc(id) else {
        return false;
    };
    let ty::Adt(def, _) = cx
        .tcx
        .type_of(impl_id)
        .instantiate_identity()
        .skip_norm_wip()
        .kind()
    else {
        return false;
    };
    let name_symbol = cx.tcx.item_name(id);
    let name = name_symbol.as_str();
    (match_def_path(cx, def.did(), &["streaming_host_sdk", "logging", "Logger"])
        && matches!(
            name,
            "record" | "record_warning" | "log_warning" | "warn" | "error" | "fatal"
        ))
        || (match_def_path(
            cx,
            def.did(),
            &["streaming_host_sdk", "outcome", "Decision"],
        ) && name == "explained")
        || (match_def_path(
            cx,
            def.did(),
            &["streaming_host_sdk", "encoder", "error", "EncoderError"],
        ) && matches!(name, "warn" | "warn_action"))
}
fn in_test(cx: &LateContext<'_>, id: HirId) -> bool {
    is_in_test(cx.tcx, id)
        || cx.tcx.hir_parent_id_iter(id).any(|id| {
            cx.tcx.hir_attrs(id).iter().any(|attr| {
                if let rustc_hir::Attribute::Parsed(AttributeKind::CfgTrace(entries)) = attr {
                    entries
                        .iter()
                        .any(|(cfg, _)| without_test(cfg) == Some(false))
                } else {
                    false
                }
            })
        })
}
fn match_def_path(cx: &LateContext<'_>, id: rustc_hir::def_id::DefId, path: &[&str]) -> bool {
    // def_path_str omits the crate prefix for local definitions. Compare the
    // resolved crate and path components explicitly so SDK self-checks and
    // downstream checks identify the same item.
    cx.tcx.crate_name(id.krate).as_str() == path[0]
        && cx
            .tcx
            .def_path(id)
            .data
            .iter()
            .filter_map(|part| part.data.get_opt_name())
            .map(|name| name.to_string())
            .eq(path[1..].iter().map(|part| (*part).to_owned()))
}

fn without_test(cfg: &CfgEntry) -> Option<bool> {
    match cfg {
        CfgEntry::NameValue {
            name: sym::test, ..
        } => Some(false),
        CfgEntry::All(items, _) => {
            if items.iter().any(|item| without_test(item) == Some(false)) {
                Some(false)
            } else if items.iter().all(|item| without_test(item) == Some(true)) {
                Some(true)
            } else {
                None
            }
        }
        CfgEntry::Any(items, _) => {
            if items.iter().any(|item| without_test(item) == Some(true)) {
                Some(true)
            } else if items.iter().all(|item| without_test(item) == Some(false)) {
                Some(false)
            } else {
                None
            }
        }
        CfgEntry::Not(item, _) => without_test(item).map(|value| !value),
        _ => None,
    }
}
