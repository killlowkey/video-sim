use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ConnectOptions, Database, DatabaseConnection, DbErr,
    EntityTrait, IntoActiveModel,
};
use sea_orm_migration::prelude::*;
use sim_core::{CreateDevice, DeviceSpec};
use std::path::Path;

mod device {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "virtual_devices")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub name: String,
        pub driver: String,
        pub config: Json,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

mod setting {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "app_settings")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub key: String,
        pub value: Json,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

struct Migrator;
#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(CreateDevices), Box::new(CreateSettings)]
    }
}

struct CreateDevices;
impl MigrationName for CreateDevices {
    fn name(&self) -> &str {
        "m20261217_000001_create_devices"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateDevices {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(device::Entity)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(device::Column::Id)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(device::Column::Name).string().not_null())
                    .col(ColumnDef::new(device::Column::Driver).string().not_null())
                    .col(ColumnDef::new(device::Column::Config).json().not_null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(device::Entity).to_owned())
            .await
    }
}

struct CreateSettings;
impl MigrationName for CreateSettings {
    fn name(&self) -> &str {
        "m20261217_000002_create_settings"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateSettings {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(setting::Entity)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(setting::Column::Key)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(setting::Column::Value).json().not_null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(setting::Entity).to_owned())
            .await
    }
}

impl From<device::Model> for DeviceSpec {
    fn from(row: device::Model) -> Self {
        Self {
            id: row.id,
            name: row.name,
            driver: row.driver,
            config: row.config,
        }
    }
}

#[derive(Clone)]
pub struct Repository(DatabaseConnection);

impl Repository {
    pub async fn open(path: &Path) -> Result<Self, DbErr> {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
            .busy_timeout(std::time::Duration::from_secs(5));
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .map_err(|err| DbErr::Custom(err.to_string()))?;
        Self::migrate(sea_orm::SqlxSqliteConnector::from_sqlx_sqlite_pool(pool)).await
    }

    pub async fn in_memory() -> Result<Self, DbErr> {
        Self::migrate(
            Database::connect(
                ConnectOptions::new("sqlite::memory:")
                    .max_connections(1)
                    .to_owned(),
            )
            .await?,
        )
        .await
    }

    async fn migrate(db: DatabaseConnection) -> Result<Self, DbErr> {
        Migrator::up(&db, None).await?;
        Ok(Self(db))
    }

    pub async fn list(&self) -> Result<Vec<DeviceSpec>, DbErr> {
        use sea_orm::QueryOrder;
        Ok(device::Entity::find()
            .order_by_asc(device::Column::Name)
            .order_by_asc(device::Column::Id)
            .all(&self.0)
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub async fn get(&self, id: &str) -> Result<Option<DeviceSpec>, DbErr> {
        Ok(device::Entity::find_by_id(id)
            .one(&self.0)
            .await?
            .map(Into::into))
    }

    pub async fn create(&self, input: CreateDevice) -> Result<DeviceSpec, DbErr> {
        Ok(device::Model {
            id: uuid::Uuid::new_v4().to_string(),
            name: input.name,
            driver: input.driver,
            config: input.config,
        }
        .into_active_model()
        .insert(&self.0)
        .await?
        .into())
    }

    pub async fn update(
        &self,
        id: &str,
        name: String,
        config: sea_orm::JsonValue,
    ) -> Result<Option<DeviceSpec>, DbErr> {
        let Some(existing) = device::Entity::find_by_id(id).one(&self.0).await? else {
            return Ok(None);
        };
        let mut active: device::ActiveModel = existing.into();
        active.name = Set(name);
        active.config = Set(config);
        Ok(Some(active.update(&self.0).await?.into()))
    }

    pub async fn delete(&self, id: &str) -> Result<bool, DbErr> {
        Ok(device::Entity::delete_by_id(id)
            .exec(&self.0)
            .await?
            .rows_affected
            != 0)
    }

    pub async fn get_setting(&self, key: &str) -> Result<Option<sea_orm::JsonValue>, DbErr> {
        Ok(setting::Entity::find_by_id(key)
            .one(&self.0)
            .await?
            .map(|row| row.value))
    }

    pub async fn set_setting(&self, key: &str, value: sea_orm::JsonValue) -> Result<(), DbErr> {
        setting::Entity::insert(setting::ActiveModel {
            key: Set(key.to_owned()),
            value: Set(value),
        })
        .on_conflict(
            sea_orm::sea_query::OnConflict::column(setting::Column::Key)
                .update_column(setting::Column::Value)
                .to_owned(),
        )
        .exec(&self.0)
        .await?;
        Ok(())
    }
}
