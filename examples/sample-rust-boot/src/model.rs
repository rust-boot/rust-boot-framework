//! Item entity + schema migration.
//!
//! The Spring sample stores items in a file-backed H2 database created from a
//! JPA entity (`ddl-auto: update`). The rust-boot equivalent is SeaORM over a
//! file-backed SQLite database with an explicit, startup migration.

pub mod items {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize, DeriveEntityModel)]
    #[sea_orm(table_name = "items")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        pub description: Option<String>,
        pub quantity: i32,
        /// RFC 3339 timestamp, set on insert (JPA's `@PrePersist` equivalent).
        pub created_at: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod migration {
    use rust_boot_core::async_trait;
    use sea_orm::{ConnectionTrait, DbErr, Schema};
    use sea_orm_migration::{MigrationName, MigrationTrait, MigratorTrait, SchemaManager};

    use super::items;

    pub struct CreateItems;

    impl MigrationName for CreateItems {
        fn name(&self) -> &str {
            "create_items"
        }
    }

    #[async_trait]
    impl MigrationTrait for CreateItems {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            let db = manager.get_connection();
            let backend = db.get_database_backend();
            db.execute_raw(
                backend.build(&Schema::new(backend).create_table_from_entity(items::Entity)),
            )
            .await?;
            Ok(())
        }
    }

    pub struct Migrator;

    #[async_trait]
    impl MigratorTrait for Migrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            vec![Box::new(CreateItems)]
        }
    }
}
