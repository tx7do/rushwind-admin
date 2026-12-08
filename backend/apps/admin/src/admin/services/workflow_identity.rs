//! The engine's `IdentityProvider`: approver rules to real users, plus the
//! standing delegation overlay.
//!
//! `USER`/`STARTER` are static and resolved here; `LEADER`/`POSITION`/`ROLE`
//! go through the resolver repo's multi-hop joins. Anything else (`EXPR` and
//! future kinds) fails closed rather than quietly producing no approver.
//!
//! Self-approval semantics follow the reference engine: the starter is dropped
//! from the resolved set, and when nothing is left the starter is kept — the
//! listener then approves their own task immediately, which is what makes a
//! one-person tenant work.

use std::sync::Arc;

use rushwind_flow::error::{FlowError, Result as FlowResult};
use rushwind_flow::model::ApproverKind;
use rushwind_flow::spi::{IdentityProvider, ResolveRequest};
use sea_orm::DatabaseConnection;

use crate::admin::data::flow_store::{flow_id_of, from_flow_id_or_zero};
use crate::admin::data::repos::{WorkflowDelegationRepo, WorkflowResolverRepo};

/// Resolves approver rules against identity data.
pub struct WorkflowIdentity {
    db: Arc<DatabaseConnection>,
}

impl WorkflowIdentity {
    /// Build over a connection pool.
    #[must_use]
    pub fn new(db: Arc<DatabaseConnection>) -> Self {
        Self { db }
    }
}

impl IdentityProvider for WorkflowIdentity {
    fn resolve_approvers(&self, req: &ResolveRequest) -> FlowResult<Vec<String>> {
        let tenant_id = from_flow_id_or_zero(&req.tenant_id);
        let starter = from_flow_id_or_zero(&req.starter_id);

        let mut ids: Vec<i64> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut push = |uid: i64| {
            if uid != 0 && seen.insert(uid) {
                ids.push(uid);
            }
        };

        for rule in &req.rules {
            match rule.kind {
                ApproverKind::User => push(from_flow_id_or_zero(&rule.value)),
                ApproverKind::Starter => push(starter),
                ApproverKind::Leader => {
                    let leader = blocking(
                        WorkflowResolverRepo::new(&self.db).resolve_org_leader(tenant_id, starter),
                    )?;
                    push(leader);
                }
                ApproverKind::Position => {
                    let position_id = from_flow_id_or_zero(&rule.value);
                    if position_id == 0 {
                        return Err(FlowError::NotConfigured(
                            "POSITION approver missing position id".to_owned(),
                        ));
                    }
                    let holders = blocking(
                        WorkflowResolverRepo::new(&self.db)
                            .resolve_position_holders(tenant_id, position_id),
                    )?;
                    holders.into_iter().for_each(&mut push);
                }
                ApproverKind::Role => {
                    let role_id = from_flow_id_or_zero(&rule.value);
                    if role_id == 0 {
                        return Err(FlowError::NotConfigured(
                            "ROLE approver missing role id".to_owned(),
                        ));
                    }
                    let members = blocking(
                        WorkflowResolverRepo::new(&self.db).resolve_role_users(tenant_id, role_id),
                    )?;
                    members.into_iter().for_each(&mut push);
                }
                other => {
                    return Err(FlowError::NotConfigured(format!(
                        "unsupported approver rule: {other:?}"
                    )));
                }
            }
        }

        // Drop the starter; keep them only when nobody else is left.
        let mut others: Vec<i64> = ids.into_iter().filter(|uid| *uid != starter).collect();
        if others.is_empty() && starter != 0 {
            others.push(starter);
        }
        Ok(others.into_iter().map(flow_id_of).collect())
    }

    fn resolve_delegate(&self, tenant_id: &str, user_id: &str) -> FlowResult<String> {
        let delegate = blocking(WorkflowDelegationRepo::new(&self.db).resolve_delegate(
            from_flow_id_or_zero(tenant_id),
            from_flow_id_or_zero(user_id),
        ))?;
        if delegate == 0 {
            Ok(user_id.to_owned())
        } else {
            Ok(flow_id_of(delegate))
        }
    }

    fn resolve_groups_for_user(&self, _tenant_id: &str, _user_id: &str) -> FlowResult<Vec<String>> {
        // There is no candidate-group model here; GROUP rules never appear in
        // the definition format.
        Ok(Vec::new())
    }
}

/// Drive one repo future to completion from a synchronous SPI call.
///
/// `flow_store` already runs every engine entry point on a worker thread with
/// its own runtime, so a fresh thread here keeps `block_on` from re-entering.
pub(crate) fn blocking<T: Send>(
    future: impl std::future::Future<Output = Result<T, crate::admin::state::StatusError>> + Send,
) -> FlowResult<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| FlowError::Store(format!("runtime: {e}")))?;
                runtime
                    .block_on(future)
                    .map_err(|e| FlowError::Store(format!("{e:?}")))
            })
            .join()
            .map_err(|_| FlowError::Store("identity worker panicked".to_owned()))?
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::{file_db, mem_db, schema};
    use rushwind_flow::model::ApproverRule;
    use rushwind_flow::runtime::Vars;

    fn user(id: i64) -> ApproverRule {
        ApproverRule {
            kind: ApproverKind::User,
            value: flow_id_of(id),
        }
    }

    fn starter_rule() -> ApproverRule {
        ApproverRule {
            kind: ApproverKind::Starter,
            value: String::new(),
        }
    }

    fn request(starter: i64, rules: Vec<ApproverRule>) -> ResolveRequest {
        ResolveRequest {
            tenant_id: flow_id_of(1),
            instance_id: flow_id_of(1),
            definition_id: flow_id_of(1),
            node_id: "n1".to_owned(),
            starter_id: flow_id_of(starter),
            instance_vars: Vars::new(),
            rules,
        }
    }

    #[tokio::test]
    async fn static_rules_are_deduped_and_ordered() {
        let db = Arc::new(mem_db().await);
        schema(&db).await;
        let identity = WorkflowIdentity::new(Arc::clone(&db));
        let rules = vec![user(5), user(5), user(6)];
        assert_eq!(
            identity.resolve_approvers(&request(1, rules)).unwrap(),
            vec![flow_id_of(5), flow_id_of(6)]
        );
    }

    #[tokio::test]
    async fn the_starter_is_dropped_unless_alone() {
        let db = Arc::new(mem_db().await);
        schema(&db).await;
        let identity = WorkflowIdentity::new(Arc::clone(&db));
        // Alone: kept, so the listener can self-approve.
        assert_eq!(
            identity
                .resolve_approvers(&request(9, vec![starter_rule()]))
                .unwrap(),
            vec![flow_id_of(9)]
        );
        // With somebody else: dropped.
        assert_eq!(
            identity
                .resolve_approvers(&request(9, vec![user(9), user(4)]))
                .unwrap(),
            vec![flow_id_of(4)]
        );
    }

    #[tokio::test]
    async fn an_unsupported_rule_fails_closed() {
        let db = Arc::new(mem_db().await);
        schema(&db).await;
        let identity = WorkflowIdentity::new(Arc::clone(&db));
        let err = identity
            .resolve_approvers(&request(
                1,
                vec![ApproverRule {
                    kind: ApproverKind::Expr,
                    value: "x > 1".to_owned(),
                }],
            ))
            .unwrap_err();
        assert!(format!("{err:?}").contains("unsupported approver rule"));
    }

    #[tokio::test]
    async fn a_position_rule_without_an_id_fails() {
        let db = Arc::new(mem_db().await);
        schema(&db).await;
        let identity = WorkflowIdentity::new(Arc::clone(&db));
        assert!(identity
            .resolve_approvers(&request(
                1,
                vec![ApproverRule {
                    kind: ApproverKind::Position,
                    value: String::new(),
                }]
            ))
            .is_err());
    }

    #[tokio::test]
    async fn a_delegation_overlays_the_assignee_and_absence_is_identity() {
        let db = Arc::new(file_db("delegation").await);
        schema(&db).await;
        let identity = WorkflowIdentity::new(Arc::clone(&db));
        // Nobody delegates yet.
        assert_eq!(
            identity
                .resolve_delegate(&flow_id_of(1), &flow_id_of(7))
                .unwrap(),
            flow_id_of(7)
        );
        WorkflowDelegationRepo::new(&db)
            .upsert(1, 1, 7, 8)
            .await
            .unwrap();
        assert_eq!(
            identity
                .resolve_delegate(&flow_id_of(1), &flow_id_of(7))
                .unwrap(),
            flow_id_of(8)
        );
    }

    #[test]
    fn group_resolution_is_empty_by_design() {
        let db = std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async {
                let db = mem_db().await;
                schema(&db).await;
                db
            })
        })
        .join()
        .expect("thread");
        let identity = WorkflowIdentity::new(Arc::new(db));
        assert!(identity
            .resolve_groups_for_user(&flow_id_of(1), &flow_id_of(1))
            .unwrap()
            .is_empty());
    }
}
