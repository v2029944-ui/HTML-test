use super::*;

const ORGANIZATIONS: &str = "temporary-organizations";
const NAMES: &str = "temporary-names";

struct TemporarySelection<'a> {
    store: &'a Storage,
    revision: i64,
    organizations: &'a [String],
    names: &'a [String],
}

impl AnalysisDatabase for TemporarySelection<'_> {
    fn connect(&self) -> Result<AnalysisConnection<'_>, String> {
        let connection = self.store.connect_analysis()?;
        self.install_filters(connection)
    }

    fn connect_snapshot(&self, control: Option<&AnalysisReadControl>) -> Result<AnalysisConnection<'_>, AnalysisReadError> {
        let connection = self.store.connect_analysis_snapshot(control)?;
        Ok(self.install_filters(connection)?)
    }
}

impl TemporarySelection<'_> {
    fn install_filters<'a>(
        &self,
        mut connection: AnalysisConnection<'a>,
    ) -> Result<AnalysisConnection<'a>, String> {
        let tx = connection.transaction().map_err(err)?;
        tx.execute_batch(
            "CREATE TEMP TABLE analysis_filters(
                 id TEXT PRIMARY KEY, revision INTEGER NOT NULL, kind TEXT NOT NULL, sealed INTEGER NOT NULL
             );
             CREATE TEMP TABLE analysis_filter_items(
                 id TEXT NOT NULL, item TEXT NOT NULL, ordinal INTEGER NOT NULL,
                 PRIMARY KEY(id,item)
             ) WITHOUT ROWID;",
        )
        .map_err(err)?;
        insert_filter(
            &tx,
            ORGANIZATIONS,
            self.revision,
            "organizations",
            self.organizations,
        )?;
        if !self.names.is_empty() {
            insert_filter(&tx, NAMES, self.revision, "names", self.names)?;
        }
        tx.commit().map_err(err)?;
        Ok(connection)
    }
}

fn insert_filter(
    c: &Connection,
    id: &str,
    revision: i64,
    kind: &str,
    items: &[String],
) -> Result<(), String> {
    c.execute(
        "INSERT INTO temp.analysis_filters VALUES(?1,?2,?3,1)",
        params![id, revision, kind],
    )
    .map_err(err)?;
    let mut insert = c
        .prepare("INSERT OR IGNORE INTO temp.analysis_filter_items VALUES(?1,?2,?3)")
        .map_err(err)?;
    for (ordinal, item) in items.iter().enumerate() {
        insert.execute(params![id, item, ordinal]).map_err(err)?;
    }
    Ok(())
}

impl Storage {
    pub(crate) fn with_temporary_analysis_scope<T, E: From<String>>(
        &self,
        revision: i64,
        report_type: &str,
        organizations: &[String],
        names: &[String],
        action: impl FnOnce(&Analytics<'_>, &AnalysisScope) -> Result<T, E>,
    ) -> Result<T, E> {
        cap(organizations.len())?;
        if !names.is_empty() {
            cap(names.len())?;
        }
        for item in organizations.iter().chain(names) {
            bounded(item)?;
        }
        let selection = TemporarySelection {
            store: self,
            revision,
            organizations,
            names,
        };
        let analysis = Analytics {
            database: &selection,
            control: None,
        };
        let scope = AnalysisScope {
            report_type: report_type.into(),
            organizations: ORGANIZATIONS.into(),
            names: (!names.is_empty()).then(|| NAMES.into()),
        };
        action(&analysis, &scope)
    }
}

#[cfg(test)]
#[path = "tests/temporary_filters.rs"]
mod tests;
