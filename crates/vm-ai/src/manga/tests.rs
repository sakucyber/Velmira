use super::*;
use crate::Panel;
use std::io::{Cursor, Read};

fn draft(chapter: u32, source: &str) -> Draft {
    Draft {
        chapter,
        source: source.into(),
        layout: Layout::Columns,
        storyboard: Some(Storyboard {
            panels: ["Close-up", "Wide shot"]
                .into_iter()
                .map(|visual| Panel {
                    visual: visual.into(),
                    source_quote: source.into(),
                })
                .collect(),
        }),
    }
}

fn render(page: &Page, png: bool) -> ComicPage {
    // The provider validates full image data before constructing a ComicPage. Persistence only
    // uses its signature and opaque bytes, so these small fixtures isolate the persistence flow.
    let (image, extension) = if png {
        (b"\x89PNG\r\n\x1a\nfixture".to_vec(), "png")
    } else {
        (b"\xff\xd8\xfffixture".to_vec(), "jpg")
    };
    ComicPage {
        storyboard: page.draft.storyboard.clone().unwrap(),
        image,
        extension,
    }
}

#[test]
fn projects_survive_reopen_and_export_in_saved_order() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("manga-projects.db");
    let mut project = Project::open(&path, "one").unwrap();
    let first = project.add(draft(2, "她推开门。")).unwrap();
    let second = project.add(draft(3, "街上在下雪。")).unwrap();
    let untouched = Project::open(&path, "two").unwrap();
    assert!(untouched.pages().unwrap().is_empty());
    drop(project);

    let mut project = Project::open(&path, "one").unwrap();
    let pages = project.pages().unwrap();
    assert_eq!(
        pages.iter().map(|page| page.id).collect::<Vec<_>>(),
        [first.id, second.id]
    );
    assert_eq!(pages[0].revision, first.revision);
    assert_eq!(pages[0].draft, first.draft);
    assert_eq!(pages[1].draft.chapter, 3);
    project
        .store_render(&pages[0], &render(&pages[0], true))
        .unwrap();
    assert!(matches!(
        project.export_cbz(Cursor::new(Vec::new())),
        Err(ProjectError::Incomplete)
    ));
    project
        .store_render(&pages[1], &render(&pages[1], false))
        .unwrap();
    project
        .move_page(&project.pages().unwrap()[1], false)
        .unwrap();

    let mut output = Cursor::new(Vec::new());
    assert_eq!(project.export_cbz(&mut output).unwrap(), 2);
    let mut archive = zip::ZipArchive::new(output).unwrap();
    let mut first_image = archive.by_name("001.jpg").unwrap();
    let mut bytes = Vec::new();
    first_image.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, render(&pages[1], false).image);
    drop(first_image);
    assert!(archive.by_name("002.png").is_ok());
}

#[test]
fn stale_edits_cannot_replace_other_window_drafts_or_images() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("manga-projects.db");
    let mut a = Project::open(&path, "same").unwrap();
    let mut b = Project::open(&path, "same").unwrap();
    let original = a.add(draft(0, "她推开门。")).unwrap();
    let saved = a.save(original.clone()).unwrap();
    let mut updated = saved.clone();
    updated.draft.layout = Layout::LeadPanel;
    let updated = b.save(updated).unwrap();
    assert_eq!(saved.revision, original.revision + 1);
    assert_eq!(updated.revision, saved.revision + 1);
    assert_eq!(saved.draft, original.draft);
    assert_eq!(updated.draft.layout, Layout::LeadPanel);
    assert!(matches!(a.save(saved.clone()), Err(ProjectError::Conflict)));
    assert!(matches!(a.remove(&saved), Err(ProjectError::Conflict)));
    let render_result = render(&saved, true);
    assert!(matches!(
        a.store_render(&saved, &render_result),
        Err(ProjectError::Conflict)
    ));

    a.store_render(&updated, &render(&updated, true)).unwrap();
    let mut current = a.pages().unwrap().remove(0);
    assert!(current.rendered);
    current.draft.layout = Layout::Rows;
    let current = a.save(current).unwrap();
    assert!(!current.rendered);
    assert!(!a.pages().unwrap()[0].rendered);
}

#[test]
fn cbz_size_budget_covers_actual_headers_for_a_full_project() {
    let mut project = Project::open(Path::new(":memory:"), "one").unwrap();
    let mut image_bytes = 0;
    for index in 0..MAX_PAGES {
        let page = project.add(draft(index, "她推开门。")).unwrap();
        let result = render(&page, index % 2 == 0);
        image_bytes += result.image.len() as i64;
        project.store_render(&page, &result).unwrap();
    }
    let mut output = Cursor::new(Vec::new());
    assert_eq!(project.export_cbz(&mut output).unwrap(), MAX_PAGES);
    let actual_overhead = output.get_ref().len() as i64 - image_bytes;
    assert!(MAX_PROJECT_IMAGE_BYTES + actual_overhead <= MAX_CBZ_BYTES);
}
