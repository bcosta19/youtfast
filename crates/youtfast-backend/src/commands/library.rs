use crate::{Context, Event, protocol::Picked};
use youtfast_core::model::Channel;
use youtfast_storage::{
    backup,
    library::{Import, Library},
    paths, takeout,
};

pub(super) async fn import_takeout(context: &Context, picked: Picked, revision: u64) {
    let Some(file) = picked.await else {
        return;
    };
    let path = file.path().to_owned();
    let import = tokio::task::spawn_blocking(move || {
        match std::fs::File::open(path) {
            Ok(file) => takeout::parse_reader(std::io::BufReader::new(file)),
            // An inaccessible file is not read without a size limit.
            Err(_) => Err("Could not open this Takeout file.".into()),
        }
    })
    .await
    .unwrap_or_else(|_| Err("Could not import this Takeout file.".into()));
    context.send(Event::Imported {
        result: Box::new(import),
        revision,
    });
}

pub(super) async fn export_library(context: &Context, picked: Picked, library: Box<Library>) {
    let Some(file) = picked.await else {
        return;
    };
    let path = file.path().to_owned();
    let dirs = context.dirs.clone();
    let result = tokio::task::spawn_blocking(move || {
        let path = dirs.export_path(&path)?;
        let json = backup::to_json(&library)?;
        paths::write_atomic(&path, json.as_bytes())
            .map_err(|_| "Could not export the library.".to_owned())
    })
    .await
    .unwrap_or_else(|_| Err("Could not export the library.".to_owned()));
    context.send(Event::Notice(match result {
        Ok(()) => "Library exported.".to_owned(),
        Err(error) => error,
    }));
}

pub(super) async fn export_opml(context: &Context, picked: Picked, subscriptions: Vec<Channel>) {
    let Some(file) = picked.await else {
        return;
    };
    let path = file.path().to_owned();
    let dirs = context.dirs.clone();
    let result = tokio::task::spawn_blocking(move || {
        let path = dirs.export_path(&path)?;
        let xml = backup::to_opml(&subscriptions);
        paths::write_atomic(&path, xml.as_bytes())
            .map_err(|_| "Could not export subscriptions as OPML.".to_owned())
    })
    .await
    .unwrap_or_else(|_| Err("Could not export subscriptions as OPML.".to_owned()));
    context.send(Event::Notice(match result {
        Ok(()) => "Subscriptions exported as OPML.".to_owned(),
        Err(error) => error,
    }));
}

pub(super) async fn import_backup(context: &Context, picked: Picked, revision: u64) {
    let Some(file) = picked.await else {
        return;
    };
    let path = file.path().to_owned();
    let import = tokio::task::spawn_blocking(move || match std::fs::File::open(path) {
        Ok(file) => backup::parse_reader(std::io::BufReader::new(file)),
        Err(_) => Err("Could not open this backup file.".into()),
    })
    .await
    .unwrap_or_else(|_| Err("Could not import this backup file.".into()));
    context.send(Event::Imported {
        result: Box::new(import),
        revision,
    });
}

pub(super) async fn merge_import(
    context: &Context,
    mut library: Box<Library>,
    import: Box<Import>,
    revision: u64,
) {
    match tokio::task::spawn_blocking(move || {
        let counts = library.merge_with_watch_later(*import);
        Event::ImportMerged {
            library,
            counts,
            revision,
        }
    })
    .await
    {
        Ok(event) => context.send(event),
        Err(_) => context.send(Event::Notice("Could not merge this Takeout file.".into())),
    }
}
