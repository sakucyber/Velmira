use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use serde_json::{json, Value};
use vm_ai::{
    analysis,
    manga::{
        automatic::{chapter_excerpts, Job, Plan, Stage},
        Layout,
    },
    service::ComicService,
};
use vm_store::{Command as StoreCommand, Event, Store};

use crate::{automatic_manga, model_settings};

const WAIT_TIMEOUT: Duration = Duration::from_secs(30);

pub enum Command {
    Status,
    Books,
    Models,
    Manga(MangaCommand),
}

pub enum MangaCommand {
    Status {
        book: String,
    },
    Run {
        book: String,
        first: Option<u32>,
        last: Option<u32>,
        pages: Option<u8>,
        style: Option<String>,
        negative_prompt: Option<String>,
        layout: Option<Layout>,
        max_pages: Option<u32>,
    },
    Pause {
        book: String,
    },
    Resume {
        book: String,
    },
    Export {
        book: String,
        output: PathBuf,
    },
    Reset {
        book: String,
    },
}

pub fn run(args: Vec<String>, default_data_dir: &Path) -> Result<(), String> {
    let (data_dir, args) = extract_data_dir(args, default_data_dir)?;
    if args.is_empty() || matches!(args[0].as_str(), "--help" | "-h" | "help") {
        print_help();
        return Ok(());
    }
    let command = parse(&args)?;
    match command {
        Command::Status => status(&data_dir),
        Command::Books => books(&data_dir),
        Command::Models => models(&data_dir),
        Command::Manga(command) => manga(&data_dir, command),
    }
}

fn extract_data_dir(args: Vec<String>, default: &Path) -> Result<(PathBuf, Vec<String>), String> {
    let mut data_dir = default.to_path_buf();
    let mut remaining = Vec::with_capacity(args.len());
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--data-dir" {
            index += 1;
            let value = args
                .get(index)
                .filter(|value| !value.is_empty())
                .ok_or("--data-dir needs a path")?;
            data_dir = PathBuf::from(value);
        } else {
            remaining.push(args[index].clone());
        }
        index += 1;
    }
    Ok((data_dir, remaining))
}

fn parse(args: &[String]) -> Result<Command, String> {
    match args.first().map(String::as_str) {
        Some("status") if args.len() == 1 => Ok(Command::Status),
        Some("books") if args.len() == 1 => Ok(Command::Books),
        Some("models") if args.len() == 1 => Ok(Command::Models),
        Some("manga") => parse_manga(&args[1..]),
        _ => Err("Unknown agent command. Run `velmira-native agent --help`.".into()),
    }
}

fn parse_manga(args: &[String]) -> Result<Command, String> {
    let Some(action) = args.first().map(String::as_str) else {
        return Err("manga needs status, run, pause, resume, export, or reset.".into());
    };
    let mut book = None;
    let mut first = None;
    let mut last = None;
    let mut pages = None;
    let mut style = None;
    let mut negative_prompt = None;
    let mut layout = None;
    let mut max_pages = None;
    let mut output = None;
    let mut yes = false;
    let mut index = 1;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "--book" => book = Some(required(args, &mut index, flag)?),
            "--first" => first = Some(parse_number(args, &mut index, flag)?),
            "--last" => last = Some(parse_number(args, &mut index, flag)?),
            "--pages" => {
                let value = parse_number::<u8>(args, &mut index, flag)?;
                if !(1..=3).contains(&value) {
                    return Err("--pages must be between 1 and 3.".into());
                }
                pages = Some(value);
            }
            "--style" => style = Some(required(args, &mut index, flag)?),
            "--negative-prompt" => negative_prompt = Some(required(args, &mut index, flag)?),
            "--layout" => {
                let value = required(args, &mut index, flag)?;
                layout = Some(match value.as_str() {
                    "automatic" => Layout::Automatic,
                    "rows" => Layout::Rows,
                    "columns" => Layout::Columns,
                    "lead-panel" => Layout::LeadPanel,
                    _ => {
                        return Err(
                            "--layout must be automatic, rows, columns, or lead-panel.".into()
                        )
                    }
                });
            }
            "--max-pages" => max_pages = Some(parse_number(args, &mut index, flag)?),
            "--output" => {
                output = Some(PathBuf::from(required(args, &mut index, flag)?));
            }
            "--yes" => yes = true,
            _ => return Err(format!("Unknown manga option: {flag}")),
        }
        index += 1;
    }
    let book = book.ok_or("manga commands need --book ID.")?;
    validate_book_id(&book)?;
    let command = match action {
        "status"
            if first.is_none()
                && last.is_none()
                && pages.is_none()
                && style.is_none()
                && negative_prompt.is_none()
                && layout.is_none()
                && max_pages.is_none()
                && output.is_none()
                && !yes =>
        {
            MangaCommand::Status { book }
        }
        "run" if output.is_none() && !yes => MangaCommand::Run {
            book,
            first,
            last,
            pages,
            style,
            negative_prompt,
            layout,
            max_pages,
        },
        "pause"
            if first.is_none()
                && last.is_none()
                && pages.is_none()
                && style.is_none()
                && negative_prompt.is_none()
                && layout.is_none()
                && max_pages.is_none()
                && output.is_none()
                && !yes =>
        {
            MangaCommand::Pause { book }
        }
        "resume"
            if first.is_none()
                && last.is_none()
                && pages.is_none()
                && style.is_none()
                && negative_prompt.is_none()
                && layout.is_none()
                && max_pages.is_none()
                && output.is_none()
                && !yes =>
        {
            MangaCommand::Resume { book }
        }
        "export"
            if first.is_none()
                && last.is_none()
                && pages.is_none()
                && style.is_none()
                && negative_prompt.is_none()
                && layout.is_none()
                && max_pages.is_none()
                && !yes =>
        {
            MangaCommand::Export {
                book,
                output: output.ok_or("manga export needs --output PATH.")?,
            }
        }
        "reset"
            if yes
                && first.is_none()
                && last.is_none()
                && pages.is_none()
                && style.is_none()
                && negative_prompt.is_none()
                && layout.is_none()
                && max_pages.is_none()
                && output.is_none() =>
        {
            MangaCommand::Reset { book }
        }
        "reset" => return Err("manga reset requires --yes.".into()),
        _ => return Err(format!("Invalid options for manga {action}.")),
    };
    Ok(Command::Manga(command))
}

fn required(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .filter(|value| !value.is_empty())
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn parse_number<T: std::str::FromStr>(
    args: &[String],
    index: &mut usize,
    flag: &str,
) -> Result<T, String> {
    let value = required(args, index, flag)?;
    value
        .parse()
        .map_err(|_| format!("{flag} needs a non-negative integer"))
}

fn validate_book_id(book: &str) -> Result<(), String> {
    if book.is_empty() || book.len() > 128 || !book.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("--book must be a 64-character hexadecimal book ID.".into());
    }
    Ok(())
}

fn print_help() {
    println!("Velmira Agent CLI (JSON output)");
    println!("  velmira-native [--data-dir PATH] agent status");
    println!("  velmira-native [--data-dir PATH] agent books");
    println!("  velmira-native [--data-dir PATH] agent models");
    println!("  velmira-native [--data-dir PATH] agent manga status --book ID");
    println!("  velmira-native [--data-dir PATH] agent manga run --book ID --first N --last N [--pages 1..3]");
    println!("      [--style TEXT] [--negative-prompt TEXT] [--layout automatic|rows|columns|lead-panel]");
    println!("      [--max-pages N]");
    println!("  velmira-native [--data-dir PATH] agent manga pause --book ID");
    println!("  velmira-native [--data-dir PATH] agent manga resume --book ID");
    println!("  velmira-native [--data-dir PATH] agent manga export --book ID --output FILE.cbz");
    println!("  velmira-native [--data-dir PATH] agent manga reset --book ID --yes");
    println!("Chapter numbers are zero-based. Existing plans are resumed unchanged.");
}

fn status(data_dir: &Path) -> Result<(), String> {
    let database = data_dir.join("velmira.db");
    let config = data_dir.join("ai-model-pool.json");
    let model_status = match model_settings::read_settings(&config) {
        Ok(profile) => match profile {
            model_settings::Profile::Pools(config) => json!({
                "kind": "pools",
                "valid": true,
                "providers": config.providers.len(),
                "models": config.models.len(),
                "pools": config.pools.len(),
                "tasks": config.task_bindings.len(),
            }),
            model_settings::Profile::Legacy(settings) => json!({
                "kind": "legacy",
                "valid": true,
                "connections": settings.connections.len(),
            }),
        },
        Err(error) => json!({ "valid": false, "error": error }),
    };
    let projects = manga_projects(data_dir)?;
    emit(&json!({
        "type": "status",
        "app": "velmira-native",
        "data_dir": data_dir,
        "database": { "path": database, "exists": database.is_file() },
        "models": model_status,
        "automatic_manga_projects": projects,
    }));
    Ok(())
}

fn books(data_dir: &Path) -> Result<(), String> {
    let items: Vec<Value> = list_all_books(data_dir)?
        .into_iter()
        .map(|book| {
            json!({
                "id": book.id,
                "title": book.title,
                "format": format!("{:?}", book.format).to_lowercase(),
                "chapter_count": book.chapter_count,
                "progress": book.progress,
            })
        })
        .collect();
    emit(&json!({ "type": "books", "books": items }));
    Ok(())
}

fn models(data_dir: &Path) -> Result<(), String> {
    let path = data_dir.join("ai-model-pool.json");
    let profile = model_settings::read_settings(&path)?;
    let (configuration, service) = match profile {
        model_settings::Profile::Pools(config) => {
            let value = serde_json::to_value(&config).map_err(|error| error.to_string())?;
            let pool = model_settings::SharedPool::default();
            let service = pool.configured_from_file(&path, &config);
            (value, service)
        }
        model_settings::Profile::Legacy(settings) => {
            let value = serde_json::to_value(&settings).map_err(|error| error.to_string())?;
            let pool = model_settings::SharedPool::default();
            let service = pool.legacy(
                &settings,
                |index| {
                    if index == 0 {
                        std::env::var("VELMIRA_API_KEY").unwrap_or_default()
                    } else {
                        String::new()
                    }
                },
                false,
            );
            (value, service)
        }
    };
    let status = match service {
        Ok(service) => {
            serde_json::to_value(service.pool().snapshot()).map_err(|error| error.to_string())?
        }
        Err(error) => json!({ "configured": false, "error": error }),
    };
    emit(&json!({
        "type": "models",
        "configuration": configuration,
        "status": status,
    }));
    Ok(())
}

fn manga(data_dir: &Path, command: MangaCommand) -> Result<(), String> {
    match command {
        MangaCommand::Status { book } => manga_status(data_dir, &book),
        MangaCommand::Run {
            book,
            first,
            last,
            pages,
            style,
            negative_prompt,
            layout,
            max_pages,
        } => manga_run(
            data_dir,
            &book,
            first,
            last,
            pages,
            style,
            negative_prompt,
            layout,
            max_pages,
        ),
        MangaCommand::Pause { book } => set_pause(data_dir, &book, true),
        MangaCommand::Resume { book } => set_pause(data_dir, &book, false),
        MangaCommand::Export { book, output } => manga_export(data_dir, &book, &output),
        MangaCommand::Reset { book } => manga_reset(data_dir, &book),
    }
}

fn manga_status(data_dir: &Path, book: &str) -> Result<(), String> {
    let folder = automatic_manga::project_folder(data_dir, book);
    let Some(plan) = automatic_manga::load_plan(&folder)? else {
        emit(&json!({ "type": "manga_status", "book": book, "exists": false }));
        return Ok(());
    };
    let job = Job::open(&folder.join("pages.sqlite3"), plan.clone())
        .map_err(|error| error.to_string())?;
    let progress = job.progress().map_err(|error| error.to_string())?;
    emit(&json!({
        "type": "manga_status",
        "book": book,
        "exists": true,
        "paused": folder.join("pause.flag").exists(),
        "plan": plan,
        "progress": progress,
        "complete": progress.done == progress.total,
    }));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn manga_run(
    data_dir: &Path,
    book_id: &str,
    first: Option<u32>,
    last: Option<u32>,
    pages: Option<u8>,
    style: Option<String>,
    negative_prompt: Option<String>,
    layout: Option<Layout>,
    max_pages: Option<u32>,
) -> Result<(), String> {
    let book = find_book(data_dir, book_id)?;
    if !matches!(
        book.format,
        vm_core::BookFormat::Txt | vm_core::BookFormat::Epub
    ) {
        return Err("Automatic manga requires a TXT or EPUB book.".into());
    }
    let folder = automatic_manga::project_folder(data_dir, book_id);
    let plan = if let Some(plan) = automatic_manga::load_plan(&folder)? {
        plan
    } else {
        let first = first.ok_or("A new manga plan needs --first N.")?;
        let last = last.ok_or("A new manga plan needs --last N.")?;
        if first > last || last >= book.chapter_count {
            return Err("Chapter range is outside this book.".into());
        }
        let plan = Plan {
            title: book.title,
            first,
            last,
            layout: layout.unwrap_or_default(),
            style: style.unwrap_or_default().chars().take(400).collect(),
            negative_prompt: negative_prompt.unwrap_or_default(),
            pages_per_chapter: pages.unwrap_or(1),
        };
        if plan.count().is_none() {
            return Err(
                "Invalid manga plan: check chapter range, page count, and negative prompt.".into(),
            );
        }
        automatic_manga::save_plan(&folder, &plan)?;
        plan
    };
    let service = load_service(data_dir)?;
    if !service.pool().has_task("planner") || !service.pool().has_task("manga_image") {
        return Err("Automatic manga requires planner and manga_image task bindings.".into());
    }
    let mut job = Job::open(&folder.join("pages.sqlite3"), plan.clone())
        .map_err(|error| error.to_string())?;
    let pause = Arc::new(AtomicBool::new(false));
    let worker_pause = Arc::clone(&pause);
    let library = data_dir.join("velmira.db");
    let analysis_path = data_dir.join("ai-chapter-analysis.db");
    let mut chapter_memory: Option<(u32, String)> = None;
    job.run(
        &service,
        |chapter, pages| {
            let source = vm_store::read_chapter(&library, book_id, chapter)
                .map_err(|error| error.to_string())?;
            chapter_excerpts(chapter, &source.paragraphs, pages)
        },
        |chapter| {
            if let Some((_, text)) = chapter_memory
                .as_ref()
                .filter(|(previous, _)| *previous == chapter)
            {
                return text.clone();
            }
            let text =
                analysis::prior_continuity(&analysis_path, book_id, chapter).unwrap_or_default();
            chapter_memory = Some((chapter, text.clone()));
            text
        },
        || worker_pause.load(Ordering::Relaxed) || folder.join("pause.flag").exists(),
        |progress, chapter, stage| {
            if max_pages.is_some_and(|limit| progress.done >= limit) {
                worker_pause.store(true, Ordering::Relaxed);
            }
            let stage = match stage {
                Stage::Reading => "reading",
                Stage::Storyboard => "storyboard",
                Stage::Rendering => "rendering",
            };
            emit(&json!({
                "type": "progress",
                "book": book_id,
                "chapter": chapter,
                "stage": stage,
                "done": progress.done,
                "total": progress.total,
            }));
        },
    )
    .map_err(|error| error.to_string())?;
    let progress = job.progress().map_err(|error| error.to_string())?;
    let complete = progress.done == progress.total;
    emit(&json!({
        "type": "manga_result",
        "book": book_id,
        "status": if complete { "complete" } else { "paused" },
        "progress": progress,
        "plan": plan,
    }));
    Ok(())
}

fn validate_export_path(output: &Path) -> Result<(), String> {
    if output.file_name().is_none() {
        return Err("--output needs a file path.".into());
    }
    #[cfg(windows)]
    if output.has_root() && !output.is_absolute() {
        return Err("--output must be a Windows path or a relative file path.".into());
    }
    if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
        if !parent.is_dir() {
            return Err(format!(
                "Export directory does not exist: {}",
                parent.display()
            ));
        }
    }
    Ok(())
}

fn manga_export(data_dir: &Path, book_id: &str, output: &Path) -> Result<(), String> {
    validate_export_path(output)?;
    let folder = automatic_manga::project_folder(data_dir, book_id);
    let plan = automatic_manga::load_plan(&folder)?
        .ok_or("No automatic manga plan exists for this book.")?;
    let mut file = File::create(output).map_err(|error| error.to_string())?;
    let mut job =
        Job::open(&folder.join("pages.sqlite3"), plan).map_err(|error| error.to_string())?;
    let pages = job
        .export(&mut file, book_id)
        .map_err(|error| error.to_string())?;
    file.flush()
        .and_then(|_| file.sync_all())
        .map_err(|error| error.to_string())?;
    emit(&json!({
        "type": "manga_export",
        "book": book_id,
        "output": output,
        "pages": pages,
    }));
    Ok(())
}

fn manga_reset(data_dir: &Path, book_id: &str) -> Result<(), String> {
    let folder = automatic_manga::project_folder(data_dir, book_id);
    let Some(plan) = automatic_manga::load_plan(&folder)? else {
        emit(&json!({ "type": "manga_reset", "book": book_id, "cleared": false }));
        return Ok(());
    };
    Job::open(&folder.join("pages.sqlite3"), plan)
        .and_then(Job::clear)
        .map_err(|error| error.to_string())?;
    fs::remove_file(folder.join("plan.json")).map_err(|error| error.to_string())?;
    let _ = fs::remove_file(folder.join("pause.flag"));
    emit(&json!({ "type": "manga_reset", "book": book_id, "cleared": true }));
    Ok(())
}

fn set_pause(data_dir: &Path, book_id: &str, paused: bool) -> Result<(), String> {
    let folder = automatic_manga::project_folder(data_dir, book_id);
    fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let path = folder.join("pause.flag");
    if paused {
        fs::write(&path, b"paused\n").map_err(|error| error.to_string())?;
    } else {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    emit(&json!({
        "type": pause_result_type(paused),
        "book": book_id,
        "paused": paused,
    }));
    Ok(())
}

fn pause_result_type(paused: bool) -> &'static str {
    if paused {
        "manga_pause"
    } else {
        "manga_resume"
    }
}

fn manga_projects(data_dir: &Path) -> Result<Vec<Value>, String> {
    let root = data_dir.join("automatic-manga");
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut projects = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        if !entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            continue;
        }
        let folder = entry.path();
        if !folder.join("plan.json").is_file() {
            continue;
        }
        let Some(book) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let plan = automatic_manga::load_plan(&folder)?;
        let progress = plan.as_ref().and_then(|plan| {
            Job::open(&folder.join("pages.sqlite3"), plan.clone())
                .ok()
                .and_then(|job| job.progress().ok())
        });
        projects.push(json!({
            "book": book,
            "paused": folder.join("pause.flag").exists(),
            "plan": plan,
            "progress": progress,
        }));
    }
    projects.sort_by_key(|project| project["book"].as_str().unwrap_or_default().to_owned());
    Ok(projects)
}

fn load_service(data_dir: &Path) -> Result<Arc<ComicService>, String> {
    let path = data_dir.join("ai-model-pool.json");
    let pool = model_settings::SharedPool::default();
    match model_settings::read_settings(&path)? {
        model_settings::Profile::Pools(config) => pool.configured_from_file(&path, &config),
        model_settings::Profile::Legacy(settings) => pool.legacy(
            &settings,
            |index| {
                if index == 0 {
                    std::env::var("VELMIRA_API_KEY").unwrap_or_default()
                } else {
                    String::new()
                }
            },
            false,
        ),
    }
}

fn find_book(data_dir: &Path, book_id: &str) -> Result<vm_core::BookSummary, String> {
    list_all_books(data_dir)?
        .into_iter()
        .find(|book| book.id == book_id)
        .ok_or_else(|| format!("Book not found: {book_id}"))
}

fn list_all_books(data_dir: &Path) -> Result<Vec<vm_core::BookSummary>, String> {
    let store =
        Store::spawn(data_dir.join("velmira.db"), || {}).map_err(|error| error.to_string())?;
    wait_ready(&store)?;
    let mut offset = 0;
    let mut all = Vec::new();
    loop {
        store
            .send(StoreCommand::ListBooks { offset })
            .map_err(|error| error.to_string())?;
        let Event::Books {
            books, has_more, ..
        } = wait_event(&store)?
        else {
            return Err("Unexpected storage response while listing books.".into());
        };
        if books.is_empty() {
            break;
        }
        offset += books.len() as u32;
        all.extend(books);
        if !has_more {
            break;
        }
    }
    Ok(all)
}

fn wait_ready(store: &Store) -> Result<(), String> {
    match wait_event(store)? {
        Event::Ready => Ok(()),
        Event::Error { operation, message } => Err(format!("{operation}: {message}")),
        _ => Err("Unexpected storage event during initialization.".into()),
    }
}

fn wait_event(store: &Store) -> Result<Event, String> {
    store
        .events()
        .recv_timeout(WAIT_TIMEOUT)
        .map_err(|error| match error {
            crossbeam_channel::RecvTimeoutError::Timeout => "Storage operation timed out.".into(),
            crossbeam_channel::RecvTimeoutError::Disconnected => {
                "Storage worker stopped unexpectedly.".into()
            }
        })
}

fn emit(value: &Value) {
    let stdout = io::stdout();
    let mut output = stdout.lock();
    let _ = serde_json::to_writer(&mut output, value);
    let _ = output.write_all(b"\n");
    let _ = output.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bounded_manga_run() {
        let args = [
            "agent",
            "manga",
            "run",
            "--book",
            &"a".repeat(64),
            "--first",
            "4",
            "--last",
            "6",
            "--pages",
            "2",
            "--max-pages",
            "3",
        ]
        .map(str::to_owned);
        let Command::Manga(MangaCommand::Run {
            book,
            first,
            last,
            pages,
            max_pages,
            ..
        }) = parse(&args[1..]).unwrap()
        else {
            panic!("expected manga run");
        };
        assert_eq!(book.len(), 64);
        assert_eq!(first, Some(4));
        assert_eq!(last, Some(6));
        assert_eq!(pages, Some(2));
        assert_eq!(max_pages, Some(3));
    }

    #[test]
    fn data_dir_option_works_before_or_after_subcommand() {
        let args = ["agent", "--data-dir", "D:/books", "status"].map(str::to_owned);
        let (dir, rest) = extract_data_dir(args.to_vec(), Path::new("default")).unwrap();
        assert_eq!(dir, PathBuf::from("D:/books"));
        assert_eq!(rest, ["agent", "status"]);
    }

    #[test]
    fn pause_flag_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let book = "a".repeat(64);
        set_pause(dir.path(), &book, true).unwrap();
        assert!(automatic_manga::project_folder(dir.path(), &book)
            .join("pause.flag")
            .is_file());
        set_pause(dir.path(), &book, false).unwrap();
        assert!(!automatic_manga::project_folder(dir.path(), &book)
            .join("pause.flag")
            .exists());
    }

    #[test]
    fn pause_and_resume_have_distinct_result_types() {
        assert_eq!(pause_result_type(true), "manga_pause");
        assert_eq!(pause_result_type(false), "manga_resume");
    }

    #[test]
    fn export_requires_an_existing_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(validate_export_path(&dir.path().join("out.cbz")).is_ok());
        assert!(validate_export_path(&dir.path().join("missing/out.cbz")).is_err());
    }
}
