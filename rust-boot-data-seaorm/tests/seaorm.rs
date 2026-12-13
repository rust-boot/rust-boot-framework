//! Real-database coverage of the SeaORM starter over **in-process sqlite**
//! (`sqlite::memory:`, max_connections forced to 1 by SeaORM's sqlite
//! driver). The fake-driver suite in `rust-boot-data/tests/guard.rs` owns the
//! state-machine assertions; this file proves the native contract:
//! begin / commit / explicit rollback / drop-rollback, repo CRUD, and the
//! migration bridge.

use std::sync::Arc;

use async_trait::async_trait;
use rust_boot_data::{CrudRepo, Migrator, TxStatus};
use rust_boot_data_seaorm::{SeaCrudRepo, SeaMigrator, SeaOrm, SeaTx};
use sea_orm::entity::prelude::*;
use sea_orm::{
    ActiveValue::{NotSet, Set},
    ConnectionTrait, IntoActiveModel, PaginatorTrait, Schema,
};
use sea_orm_migration::{prelude::*, MigrationName, MigrationTrait};

mod orders {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "orders")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub customer: String,
        pub qty: i32,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

use orders as orders_ent;

mod products {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "products")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub sku: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

fn order(id: i32, customer: &str, qty: i32) -> orders_ent::Model {
    orders_ent::Model {
        id,
        customer: customer.into(),
        qty,
    }
}

async fn memory_db() -> DatabaseConnection {
    let db = SeaOrm::connect("sqlite::memory:").await.unwrap();
    let backend = db.get_database_backend();
    let create = Schema::new(backend).create_table_from_entity(orders_ent::Entity);
    db.execute_raw(backend.build(&create)).await.unwrap();
    db
}

// ---- transaction contract ---------------------------------------------------

#[tokio::test]
async fn commit_persists_rows() {
    let db = memory_db().await;
    let mut tx = SeaTx::begin(&db).await.unwrap();
    assert_eq!(tx.status(), TxStatus::Active);

    // Participating call threads the native executor (ADR-0010): all work in
    // scope must go through `tx.executor()` — the single sqlite connection is
    // held by the transaction.
    orders_ent::Entity::insert(order(1, "alice", 3).into_active_model())
        .exec(tx.executor())
        .await
        .unwrap();

    tx.commit().await.unwrap();

    let rows = orders_ent::Entity::find().all(&db).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].customer, "alice");
}

#[tokio::test]
async fn explicit_rollback_discards_rows() {
    let db = memory_db().await;
    let mut tx = SeaTx::begin(&db).await.unwrap();
    orders_ent::Entity::insert(order(1, "bob", 1).into_active_model())
        .exec(tx.executor())
        .await
        .unwrap();
    tx.rollback().await.unwrap();

    assert_eq!(orders_ent::Entity::find().count(&db).await.unwrap(), 0);
}

#[tokio::test]
async fn guard_drop_rolls_back_uncommitted_work() {
    let db = memory_db().await;
    {
        let mut tx = SeaTx::begin(&db).await.unwrap();
        orders_ent::Entity::insert(order(1, "carol", 2).into_active_model())
            .exec(tx.executor())
            .await
            .unwrap();
        // scope exits without commit: TxState::Drop takes no async path, the
        // native DatabaseTransaction Drop queues the rollback, and the next
        // operation on this (single) pooled connection observes it.
    }
    assert_eq!(orders_ent::Entity::find().count(&db).await.unwrap(), 0);
}

#[tokio::test]
async fn error_before_commit_rolls_back_via_drop() {
    async fn place_order(db: &DatabaseConnection, fail: bool) -> Result<(), sea_orm::DbErr> {
        let mut tx = SeaTx::begin(db).await?;
        orders_ent::Entity::insert(order(1, "dave", 5).into_active_model())
            .exec(tx.executor())
            .await?;
        if fail {
            return Err(DbErr::RecordNotFound("business rule".into()));
        }
        tx.commit().await
    }

    let db = memory_db().await;
    assert!(place_order(&db, true).await.is_err());
    assert_eq!(orders_ent::Entity::find().count(&db).await.unwrap(), 0);

    place_order(&db, false).await.unwrap();
    assert_eq!(orders_ent::Entity::find().count(&db).await.unwrap(), 1);
}

#[tokio::test]
async fn guard_status_reflects_completion() {
    let db = memory_db().await;
    let tx = SeaTx::begin(&db).await.unwrap();
    tx.rollback().await.unwrap();

    let tx = SeaTx::begin(&db).await.unwrap();
    assert!(tx.is_active());
    tx.commit().await.unwrap();
}

// ---- SeaCrudRepo ------------------------------------------------------------

#[tokio::test]
async fn crud_repo_round_trip_and_pages() {
    let db = Arc::new(memory_db().await);
    let repo = SeaCrudRepo::<orders_ent::Entity>::new(Arc::clone(&db));

    let created = repo.create(&order(1, "erin", 1)).await.unwrap();
    assert_eq!(created, order(1, "erin", 1));
    assert_eq!(repo.find_by_id(1).await.unwrap(), Some(created));

    repo.update(&order(1, "erin", 9)).await.unwrap();
    assert_eq!(repo.find_by_id(1).await.unwrap().unwrap().qty, 9);

    repo.create(&order(2, "fred", 2)).await.unwrap();
    repo.create(&order(3, "gina", 3)).await.unwrap();
    assert_eq!(repo.list(2, 0).await.unwrap().len(), 2);
    assert_eq!(repo.list(2, 2).await.unwrap().len(), 1);
    assert_eq!(repo.list(10, 100).await.unwrap().len(), 0);

    repo.delete(2).await.unwrap();
    assert!(repo.find_by_id(2).await.unwrap().is_none());
}

#[tokio::test]
async fn crud_repo_resolves_through_app_context_dyn_seam() {
    // ADR-0019: an app hands the registry `Arc<dyn CrudRepo<…>>` and
    // `get_dyn` retrieves exactly it.
    use rust_boot_core::AppContext;

    let db = Arc::new(memory_db().await);
    let repo: Arc<dyn CrudRepo<orders_ent::Model, Id = i32, Error = DbErr>> =
        Arc::new(SeaCrudRepo::<orders_ent::Entity>::new(Arc::clone(&db)));
    let check = Arc::clone(&repo);

    let ctx = AppContext::builder()
        .register_dyn(repo)
        .build()
        .expect("graph with a dyn CrudRepo leaf builds");

    let dyn_repo = ctx
        .get_dyn::<dyn CrudRepo<orders_ent::Model, Id = i32, Error = DbErr>>()
        .expect("trait object resolves by TypeId");
    dyn_repo.create(&order(1, "hank", 1)).await.unwrap();
    assert_eq!(check.find_by_id(1).await.unwrap().unwrap().customer, "hank");
}

// ---- SeaMigrator ------------------------------------------------------------

/// Schema migration creating `products` straight from the entity model —
/// the minimum honest `MigrationTrait` (up-only for 6a; down is not needed
/// to prove the bridge).
struct CreateProducts;

impl MigrationName for CreateProducts {
    fn name(&self) -> &str {
        "CreateProducts"
    }
}

#[async_trait]
impl MigrationTrait for CreateProducts {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        let backend = db.get_database_backend();
        let create = Schema::new(backend).create_table_from_entity(products::Entity);
        db.execute_raw(backend.build(&create)).await?;
        Ok(())
    }
}

struct ProductsMigrator;

#[async_trait]
impl MigratorTrait for ProductsMigrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(CreateProducts)]
    }
}

#[tokio::test]
async fn sea_migrator_applies_and_is_idempotent() {
    let db = Arc::new(SeaOrm::connect("sqlite::memory:").await.unwrap());
    let migrator = SeaMigrator::<ProductsMigrator>::new(Arc::clone(&db));
    assert_eq!(migrator.name(), "sea-orm");

    migrator.migrate().await.unwrap();
    products::Entity::insert(products::ActiveModel {
        id: NotSet,
        sku: Set("widget".to_owned()),
    })
    .exec(db.as_ref())
    .await
    .unwrap();

    // Second run: nothing pending — the `seaql_migrations` tracking table
    // makes the bridge safe under `MigrationLifecycle` restarts.
    migrator.migrate().await.unwrap();
    assert_eq!(
        products::Entity::find().count(db.as_ref()).await.unwrap(),
        1
    );
}

#[tokio::test]
async fn migration_error_carries_backend_context() {
    struct Boom;
    impl MigrationName for Boom {
        fn name(&self) -> &str {
            "Boom"
        }
    }
    #[async_trait]
    impl MigrationTrait for Boom {
        async fn up(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
            Err(DbErr::Custom("boom".into()))
        }
    }
    struct BoomMigrator;
    #[async_trait]
    impl MigratorTrait for BoomMigrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            vec![Box::new(Boom)]
        }
    }

    let db = Arc::new(SeaOrm::connect("sqlite::memory:").await.unwrap());
    let migrator = SeaMigrator::<BoomMigrator>::new(db);
    let err = migrator.migrate().await.unwrap_err();
    // `MigratorTrait::up` surfaces the failing migration's raw DbErr; the
    // framework wrapper attributes it to the "sea-orm" migrator. Both the
    // backend message and the source chain must survive.
    let msg = err.to_string();
    assert!(msg.contains("sea-orm"), "got: {msg}");
    assert!(msg.contains("boom"), "got: {msg}");
    assert_eq!(err.name(), "sea-orm");
}
