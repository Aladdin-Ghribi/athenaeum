mod catalog;
mod error;
mod library;
mod openstax;
mod pdfmeta;
mod translate;

use std::path::PathBuf;

use tauri::{AppHandle, Manager, State};

use catalog::{CatalogItem, CatalogPage, WorkDetails};
use error::Result;
use library::{Book, BookPatch, Library};

struct Http(reqwest::Client);

// ---- Local shelves -------------------------------------------------------

#[tauri::command]
fn list_books(lib: State<'_, Library>) -> Vec<Book> {
    lib.list()
}

/// Copies the chosen PDFs into the library. Returns what was added and a
/// message for each file that was skipped.
#[tauri::command]
async fn import_books(
    lib: State<'_, Library>,
    paths: Vec<String>,
) -> Result<(Vec<Book>, Vec<String>)> {
    let mut added = Vec::new();
    let mut skipped = Vec::new();
    for p in paths {
        match lib.import(&PathBuf::from(&p)) {
            Ok(b) => added.push(b),
            Err(e) => skipped.push(e.to_string()),
        }
    }
    Ok((added, skipped))
}

/// Looks an imported book up online and fills in missing details.
#[tauri::command]
async fn lookup_details(
    http: State<'_, Http>,
    lib: State<'_, Library>,
    os: State<'_, openstax::Cache>,
    id: String,
) -> Result<Book> {
    catalog::lookup(&http.0, &lib, &os, &id).await
}

/// Arabic translation of text selected in the reader.
#[tauri::command]
async fn translate_text(tr: State<'_, translate::Translator>, text: String) -> Result<translate::Translation> {
    tr.translate(&text).await
}

#[tauri::command]
fn update_book(lib: State<'_, Library>, id: String, patch: BookPatch) -> Result<Book> {
    lib.update(&id, patch)
}

#[tauri::command]
fn delete_book(lib: State<'_, Library>, id: String) -> Result<()> {
    lib.remove(&id)
}

#[tauri::command]
fn mark_opened(lib: State<'_, Library>, id: String) -> Result<()> {
    lib.touch(&id)
}

#[tauri::command]
fn library_folder(lib: State<'_, Library>) -> String {
    lib.books_dir().to_string_lossy().into_owned()
}

// ---- Open market ---------------------------------------------------------

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn catalog_search(
    http: State<'_, Http>,
    lib: State<'_, Library>,
    os: State<'_, openstax::Cache>,
    collection: Option<String>,
    subject: Option<String>,
    query: Option<String>,
    sort: Option<String>,
    page: Option<u32>,
) -> Result<CatalogPage> {
    catalog::search(&http.0, &lib, &os, collection, subject, query, sort, page.unwrap_or(1)).await
}

#[tauri::command]
async fn catalog_details(
    http: State<'_, Http>,
    os: State<'_, openstax::Cache>,
    key: String,
) -> Result<WorkDetails> {
    catalog::details(&http.0, &os, &key).await
}

#[tauri::command]
async fn download_book(
    app: AppHandle,
    http: State<'_, Http>,
    lib: State<'_, Library>,
    os: State<'_, openstax::Cache>,
    item: CatalogItem,
) -> Result<Book> {
    catalog::download(&app, &http.0, &lib, &os, item).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let root = app.path().app_data_dir()?;
            app.manage(Library::open(root)?);
            app.manage(Http(catalog::client()));
            app.manage(openstax::Cache::default());
            app.manage(translate::Translator::new());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_books,
            import_books,
            update_book,
            lookup_details,
            translate_text,
            delete_book,
            mark_opened,
            library_folder,
            catalog_search,
            catalog_details,
            download_book,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Athenaeum");
}
