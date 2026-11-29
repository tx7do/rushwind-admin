//! NotificationRuleRepo — platform-global routing rules (event_type unique).

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use crate::admin::data::sys_notification_rules as entity;
use crate::admin::state::{db_err, StatusError};

repo_shell!(global NotificationRuleRepo, entity, "notification rule");

impl<'a> NotificationRuleRepo<'a> {
    /// event_type is the unique key: dedupe before create/route-change.
    pub async fn find_by_event_type(
        &self,
        event_type: &str,
    ) -> Result<Option<entity::Model>, StatusError> {
        entity::Entity::find()
            .filter(entity::Column::EventType.eq(event_type))
            .one(self.db)
            .await
            .map_err(db_err)
    }
}
