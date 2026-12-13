//! Generic CRUD repository over SeaORM's `EntityTrait` (hand-written, no
//! proc-macro — `#[sea_repository]`/`#[finders]` sugar is Increment 6b).

use std::marker::PhantomData;
use std::sync::Arc;

use async_trait::async_trait;
use rust_boot_data::CrudRepo;
use sea_orm::{
    ActiveModelTrait, ActiveValue, DbErr, EntityTrait, IntoActiveModel, Iterable, PrimaryKeyTrait,
    QuerySelect,
};

/// [`CrudRepo`] implemented for any SeaORM entity, bound to a pool.
///
/// `create` inserts and re-reads the row so database-managed columns
/// (autoincrement ids, defaults) are reflected in the returned model — the
/// closest analogue of `JpaRepository::save` without an identity map.
pub struct SeaCrudRepo<E: EntityTrait> {
    db: Arc<sea_orm::DatabaseConnection>,
    _entity: PhantomData<E>,
}

impl<E: EntityTrait> SeaCrudRepo<E> {
    /// Bind to a shared pool handle (the app registers the
    /// `Arc<DatabaseConnection>` it already uses for transactions).
    pub fn new(db: Arc<sea_orm::DatabaseConnection>) -> Self {
        Self {
            db,
            _entity: PhantomData,
        }
    }

    /// Escape hatch to the native pool (Specifications-style dynamic queries
    /// stay SeaORM-side, ADR-0004 §Decision.2).
    pub fn db(&self) -> &sea_orm::DatabaseConnection {
        &self.db
    }
}

#[async_trait]
impl<E> CrudRepo<E::Model> for SeaCrudRepo<E>
where
    E: EntityTrait,
    E::Model: Clone + Send + Sync + 'static,
    E::Model: IntoActiveModel<E::ActiveModel>,
    E::ActiveModel: Send + Sync,
    <E::PrimaryKey as PrimaryKeyTrait>::ValueType: Clone + Send + Sync + 'static,
{
    type Id = <E::PrimaryKey as PrimaryKeyTrait>::ValueType;
    type Error = DbErr;

    async fn create(&self, entity: &E::Model) -> Result<E::Model, DbErr> {
        let result = E::insert(entity.clone().into_active_model())
            .exec(self.db.as_ref())
            .await?;
        // Re-read so database-managed columns (autoincrement, defaults) are
        // reflected in the returned model.
        E::find_by_id(result.last_insert_id)
            .one(self.db.as_ref())
            .await?
            .ok_or_else(|| DbErr::RecordNotFound("row vanished after insert".into()))
    }

    async fn find_by_id(&self, id: Self::Id) -> Result<Option<E::Model>, DbErr> {
        E::find_by_id(id).one(self.db.as_ref()).await
    }

    async fn update(&self, entity: &E::Model) -> Result<E::Model, DbErr> {
        let mut am = entity.clone().into_active_model();
        // `DeriveEntityModel`'s `From<Model>` marks every column
        // `Unchanged`; SeaORM's UPDATE only emits SET clauses for `Set`
        // values, so whole-row save semantics must promote them explicitly.
        // The pk is harmless to promote: `prepare_filters` filters on
        // `Set(pk)` or `Unchanged(pk)` alike (the WHERE key), while
        // `prepare_values` always skips pk columns from the SET list.
        // Verified empirically in the 6a step-2 tests — without this,
        // updates silently no-op.
        for col in E::Column::iter() {
            if let ActiveValue::Unchanged(v) = am.get(col) {
                am.set(col, v);
            }
        }
        E::update(am).exec(self.db.as_ref()).await
    }

    async fn delete(&self, id: Self::Id) -> Result<(), DbErr> {
        E::delete_by_id(id).exec(self.db.as_ref()).await?;
        Ok(())
    }

    async fn list(&self, limit: u64, offset: u64) -> Result<Vec<E::Model>, DbErr> {
        E::find()
            .limit(limit)
            .offset(offset)
            .all(self.db.as_ref())
            .await
    }
}
