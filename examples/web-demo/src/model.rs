//! SeaORM entities + the app's schema migration, bridged to the framework
//! `Migrator` seam by `SeaMigrator` (LLD-04 §4).

pub mod orders {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, serde::Serialize, DeriveEntityModel)]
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

/// Second table: the POST writes to *both* tables inside one guard, so a
/// rollback visibly undoes both statements (atomicity demo).
pub mod audit {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, serde::Serialize, DeriveEntityModel)]
    #[sea_orm(table_name = "audit")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub note: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// The demo's migrations. `up`-only keeps it small; `down` is plain
/// `MigrationTrait` too.
pub mod migration {
    use super::{audit, orders};
    use rust_boot_core::async_trait;
    use sea_orm::{ConnectionTrait, DbErr, Schema};
    use sea_orm_migration::{MigrationName, MigrationTrait, MigratorTrait, SchemaManager};

    pub struct CreateTables;

    impl MigrationName for CreateTables {
        fn name(&self) -> &str {
            "create_tables"
        }
    }

    #[async_trait]
    impl MigrationTrait for CreateTables {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            let db = manager.get_connection();
            let backend = db.get_database_backend();
            for stmt in [
                Schema::new(backend).create_table_from_entity(orders::Entity),
                Schema::new(backend).create_table_from_entity(audit::Entity),
            ] {
                db.execute_raw(backend.build(&stmt)).await?;
            }
            Ok(())
        }
    }

    pub struct Migrator;

    #[async_trait]
    impl MigratorTrait for Migrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            vec![Box::new(CreateTables)]
        }
    }
}
