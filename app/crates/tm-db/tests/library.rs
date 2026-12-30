//! Ports of the Kotlin self-tests that exercise the database: MigrationSelfTest (all checks),
//! LibraryUpdateSelfTest's `syncChapters` semantics, and CategorySelfTest's repo checks.

use std::collections::BTreeSet;

use rusqlite::Connection;
use tm_db::{Db, SourceChapter, SourceManga, SCHEMA_VERSION};

fn ch(url: &str, name: &str) -> SourceChapter {
    SourceChapter {
        url: url.into(),
        name: name.into(),
        date_upload: 1,
        chapter_number: 1.0,
        scanlator: None,
    }
}

fn manga(url: &str, title: &str) -> SourceManga {
    SourceManga {
        url: url.into(),
        title: title.into(),
        ..Default::default()
    }
}

#[test]
fn fresh_database_has_kotlin_schema_version() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("t.db");
    drop(Db::open(&p).unwrap());
    let c = Connection::open(&p).unwrap();
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 32);
    assert_eq!(SCHEMA_VERSION, 32);
}

#[test]
fn migration_29_to_30_preserves_rows() {
    // Port of MigrationSelfTest: build current schema, roll back what 29.sqm and 30.sqm add, reopen.
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("migrate.db");
    {
        let db = Db::open(&p).unwrap();
        db.add_to_library(0, &manga("/keepme", "Survivor"), &[ch("c1", "One")])
            .unwrap();
    }
    {
        let c = Connection::open(&p).unwrap();
        c.execute_batch("DROP TABLE ebook_annotations; DROP TABLE ebook_bookmarks;")
            .unwrap();
        for col in [
            "notes",
            "version",
            "last_modified_at",
            "favorite_modified_at",
            "memo",
            "media_type",
            "ebook_format",
        ] {
            c.execute_batch(&format!("ALTER TABLE mangas DROP COLUMN {col}"))
                .unwrap();
        }
        for col in ["last_modified_at", "version", "memo"] {
            c.execute_batch(&format!("ALTER TABLE chapters DROP COLUMN {col}"))
                .unwrap();
        }
        c.execute_batch(
            "ALTER TABLE categories DROP COLUMN media_type; DROP TABLE backup_passthrough; PRAGMA user_version = 29;",
        )
            .unwrap();
    }
    let db = Db::open(&p).unwrap();
    let lib = db.library().unwrap();
    assert_eq!(lib.len(), 1);
    let m = &lib[0];
    assert_eq!(m.title, "Survivor");
    assert_eq!(m.notes, "");
    assert_eq!(m.memo, "{}");
    assert_eq!(m.version, 0);
    assert_eq!(m.last_modified_at, 0);
    assert_eq!(m.media_type, 0);
    assert_eq!(m.ebook_format, None);
    db.write(|c| {
        c.execute(
            "INSERT INTO backup_passthrough(kind, payload) VALUES ('preferences', x'010203')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn migration_30_to_31_preserves_rows_and_adds_ebook_tables() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("migrate30.db");
    {
        let db = Db::open(&p).unwrap();
        db.add_to_library(0, &manga("/m30", "Legacy Manga"), &[ch("c1", "Ch 1")])
            .unwrap();
    }
    {
        let c = Connection::open(&p).unwrap();
        c.execute_batch(
            "DROP TABLE ebook_annotations;
             DROP TABLE ebook_bookmarks;
             ALTER TABLE mangas DROP COLUMN media_type;
             ALTER TABLE mangas DROP COLUMN ebook_format;
             ALTER TABLE categories DROP COLUMN media_type;
             PRAGMA user_version = 30;",
        )
        .unwrap();
    }
    let db = Db::open(&p).unwrap();
    let v: i64 = db
        .conn()
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 32);
    let lib = db.library().unwrap();
    assert_eq!(lib.len(), 1);
    assert_eq!(lib[0].title, "Legacy Manga");
    assert_eq!(lib[0].media_type, tm_db::media_type::MANGA);
    assert_eq!(lib[0].ebook_format, None);
}

#[test]
fn newer_database_opens_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("new.db");
    drop(Db::open(&p).unwrap());
    Connection::open(&p)
        .unwrap()
        .execute_batch(&format!("PRAGMA user_version = {}", SCHEMA_VERSION + 1))
        .unwrap();
    let db = Db::open(&p).unwrap();
    assert!(db.is_read_only());
    assert!(db.library().is_ok());
    assert!(db.create_category("x").is_err());
}

#[test]
fn add_to_library_upserts_and_keeps_read_state() {
    let db = Db::open_in_memory().unwrap();
    let id = db
        .add_to_library(
            7,
            &manga("/m", "Title"),
            &[ch("c2", "Two"), ch("c1", "One")],
        )
        .unwrap();
    let chapters = db.chapters(id).unwrap();
    assert_eq!(chapters.len(), 2);
    let one = chapters.iter().find(|c| c.url == "c1").unwrap();
    db.mark_progress(one.id, 5, 3, true).unwrap();
    // Unfavourite then re-add: same row, read state intact, no duplicate chapters.
    db.remove_from_library(7, "/m").unwrap();
    assert!(db.library().unwrap().is_empty());
    let again = db
        .add_to_library(
            7,
            &manga("/m", "Title 2"),
            &[ch("c2", "Two"), ch("c1", "One")],
        )
        .unwrap();
    assert_eq!(again, id);
    let chapters = db.chapters(id).unwrap();
    assert_eq!(chapters.len(), 2);
    let one = chapters.iter().find(|c| c.url == "c1").unwrap();
    assert!(one.read);
    assert_eq!(one.last_page_read, 5);
    assert_eq!(db.library().unwrap()[0].title, "Title 2");
}

#[test]
fn sync_chapters_adds_new_and_never_touches_read_state() {
    let db = Db::open_in_memory().unwrap();
    let id = db
        .add_to_library(7, &manga("/m", "T"), &[ch("c2", "Two"), ch("c1", "One")])
        .unwrap();
    let c1 = db
        .chapters(id)
        .unwrap()
        .into_iter()
        .find(|c| c.url == "c1")
        .unwrap();
    db.mark_progress(c1.id, 9, 0, true).unwrap();

    let fresh = [ch("c3", "Three"), ch("c2", "Two (fixed)"), ch("c1", "One")];
    assert_eq!(db.sync_chapters(id, &fresh).unwrap(), 1);
    let list = db.chapters(id).unwrap();
    assert_eq!(list.len(), 3);
    let by = |u: &str| list.iter().find(|c| c.url == u).unwrap().clone();
    assert_eq!(by("c3").source_order, 0);
    assert_eq!(by("c2").source_order, 1);
    assert_eq!(by("c2").name, "Two (fixed)");
    assert_eq!(by("c1").source_order, 2);
    assert!(by("c1").read);
    assert_eq!(by("c1").last_page_read, 9);
    assert_eq!(db.sync_chapters(id, &fresh).unwrap(), 0, "idempotent");
    assert_eq!(db.unread_counts().unwrap().get(&id), Some(&2));
}

fn numbered(url: &str, name: &str, number: f64, scanlator: &str) -> SourceChapter {
    SourceChapter {
        url: url.into(),
        name: name.into(),
        date_upload: 1,
        chapter_number: number,
        scanlator: Some(scanlator.into()),
    }
}

#[test]
fn sync_chapters_follows_a_source_that_moved_its_chapters() {
    // The source changed its address: same chapters, new urls. Read state, history and row ids
    // stay, nothing is duplicated.
    let db = Db::open_in_memory().unwrap();
    let old = [
        numbered("old/2", "Chapter 2", 2.0, "old.example"),
        numbered("old/1", "Chapter 1", 1.0, "old.example"),
    ];
    let id = db.add_to_library(7, &manga("/m", "T"), &old).unwrap();
    let before = db.chapters(id).unwrap();
    let one = before.iter().find(|c| c.url == "old/1").unwrap().clone();
    db.mark_progress(one.id, 4, 0, true).unwrap();

    let moved = [
        numbered("new/3", "Chapter 3", 3.0, "new.example"),
        numbered("new/2", "Chapter 2", 2.0, "new.example"),
        numbered("new/1", "Chapter 1", 1.0, "new.example"),
    ];
    assert_eq!(
        db.sync_chapters(id, &moved).unwrap(),
        1,
        "only chapter 3 is new"
    );
    let after = db.chapters(id).unwrap();
    assert_eq!(after.len(), 3);
    let ch1 = after.iter().find(|c| c.url == "new/1").unwrap();
    assert_eq!(ch1.id, one.id, "the same row, at its new url");
    assert!(ch1.read);
    assert_eq!(ch1.scanlator.as_deref(), Some("new.example"));
    assert!(after.iter().all(|c| c.url.starts_with("new/")));
}

#[test]
fn sync_chapters_hands_read_state_to_a_duplicate_and_removes_the_old_one() {
    // A refresh before this fix had already added the new urls next to the old ones, so the new
    // chapters exist by url and the old read ones are gone from the source.
    let db = Db::open_in_memory().unwrap();
    let both = [
        numbered("new/1", "Chapter 1", 1.0, "new.example"),
        numbered("old/1", "Chapter 1", 1.0, "old.example"),
    ];
    let id = db.add_to_library(7, &manga("/m", "T"), &both).unwrap();
    let old = db
        .chapters(id)
        .unwrap()
        .into_iter()
        .find(|c| c.url == "old/1")
        .unwrap();
    db.mark_progress(old.id, 9, 0, true).unwrap();

    db.sync_chapters(id, &[numbered("new/1", "Chapter 1", 1.0, "new.example")])
        .unwrap();
    let after = db.chapters(id).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].url, "new/1");
    assert!(after[0].read, "the read mark came across");
}

#[test]
fn sync_chapters_removes_vanished_chapters_but_not_on_an_empty_list() {
    let db = Db::open_in_memory().unwrap();
    let id = db
        .add_to_library(
            7,
            &manga("/m", "T"),
            &[
                numbered("a", "Chapter 2", 2.0, "s"),
                numbered("b", "Chapter 1", 1.0, "s"),
            ],
        )
        .unwrap();
    assert_eq!(db.sync_chapters(id, &[]).unwrap(), 0);
    assert_eq!(
        db.chapters(id).unwrap().len(),
        2,
        "an empty answer removes nothing"
    );
    db.sync_chapters(id, &[numbered("a", "Chapter 2", 2.0, "s")])
        .unwrap();
    let left: Vec<String> = db
        .chapters(id)
        .unwrap()
        .into_iter()
        .map(|c| c.url)
        .collect();
    assert_eq!(left, ["a"]);
}

#[test]
fn categories_crud_order_and_assignment() {
    let db = Db::open_in_memory().unwrap();
    let a = db.create_category("Action").unwrap().unwrap();
    let b = db.create_category("  Romance ").unwrap().unwrap();
    assert_eq!(
        db.create_category("action").unwrap(),
        Some(a),
        "case-insensitive names"
    );
    assert_eq!(db.create_category("   ").unwrap(), None);
    let names = |db: &Db| {
        db.categories()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&db), ["Action", "Romance"]);
    db.move_category(b, true).unwrap();
    assert_eq!(names(&db), ["Romance", "Action"]);
    db.move_category(b, true).unwrap();
    assert_eq!(
        names(&db),
        ["Romance", "Action"],
        "moving the first up is a no-op"
    );
    let sorts: Vec<i64> = db.categories().unwrap().iter().map(|c| c.sort).collect();
    assert_eq!(sorts, [0, 1], "sort stays dense");
    db.rename_category(a, "Shounen").unwrap();

    let m = db.add_to_library(0, &manga("x", "X"), &[]).unwrap();
    db.set_manga_categories(m, &BTreeSet::from([a, b])).unwrap();
    assert_eq!(
        db.category_assignments().unwrap()[&m],
        BTreeSet::from([a, b])
    );
    db.set_manga_categories(m, &BTreeSet::from([b])).unwrap();
    assert_eq!(db.category_assignments().unwrap()[&m], BTreeSet::from([b]));
    db.delete_category(b).unwrap();
    assert!(!db.category_assignments().unwrap().contains_key(&m));
    assert_eq!(names(&db), ["Shounen"]);
}

#[test]
fn history_drives_recents() {
    let db = Db::open_in_memory().unwrap();
    let m = db
        .add_to_library(0, &manga("x", "X"), &[ch("a", "A"), ch("b", "B")])
        .unwrap();
    let chs = db.chapters(m).unwrap();
    db.record_history_at(chs[0].id, 100).unwrap();
    db.record_history_at(chs[1].id, 200).unwrap();
    db.record_history_at(chs[0].id, 300).unwrap();
    let r = db.recents().unwrap();
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].chapter.id, chs[0].id);
    assert_eq!(r[0].last_read, 300);
    assert_eq!(r[0].manga.title, "X");
}

#[test]
fn extension_repos_round_trip() {
    let db = Db::open_in_memory().unwrap();
    let r = tm_db::ExtensionRepo {
        base_url: "https://x/index.pb".into(),
        name: "X".into(),
        short_name: None,
        website: "https://x".into(),
        signing_key_fingerprint: "ab".into(),
    };
    db.upsert_extension_repo(&r).unwrap();
    db.upsert_extension_repo(&tm_db::ExtensionRepo {
        name: "Y".into(),
        ..r.clone()
    })
    .unwrap();
    let all = db.extension_repos().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name, "Y");
    db.delete_extension_repo(&r.base_url).unwrap();
    assert!(db.extension_repos().unwrap().is_empty());
}

#[test]
fn browsed_manga_is_stored_without_joining_the_library() {
    let db = Db::open_in_memory().unwrap();
    let (id, added) = db
        .upsert_online(
            9,
            &manga("/b", "Browsed"),
            &[ch("c2", "Two"), ch("c1", "One")],
        )
        .unwrap();
    assert_eq!(added, 2);
    assert!(
        db.library().unwrap().is_empty(),
        "browsing does not favourite"
    );
    let stored = db.manga(id).unwrap().unwrap();
    assert!(!stored.favorite);

    // Reading progress on a browsed manga survives a later visit and the heart.
    let c1 = db
        .chapters(id)
        .unwrap()
        .into_iter()
        .find(|c| c.url == "c1")
        .unwrap();
    db.mark_progress(c1.id, 4, 2, false).unwrap();
    let (again, added) = db
        .upsert_online(
            9,
            &manga("/b", "Browsed v2"),
            &[ch("c3", "Three"), ch("c2", "Two"), ch("c1", "One")],
        )
        .unwrap();
    assert_eq!((again, added), (id, 1));
    assert_eq!(db.manga(id).unwrap().unwrap().title, "Browsed v2");

    db.set_favorite(id, true).unwrap();
    let lib = db.library().unwrap();
    assert_eq!(lib.len(), 1);
    assert!(lib[0].date_added.unwrap_or(0) > 0);
    let c1 = db
        .chapters(id)
        .unwrap()
        .into_iter()
        .find(|c| c.url == "c1")
        .unwrap();
    assert_eq!(c1.last_page_read, 4);

    // A details-only refresh (no chapters) leaves the chapter list alone.
    db.upsert_online(9, &manga("/b", "Browsed v2"), &[])
        .unwrap();
    assert_eq!(db.chapters(id).unwrap().len(), 3);
    assert!(
        db.manga(id).unwrap().unwrap().favorite,
        "refresh keeps the heart"
    );
}

#[test]
fn track_rows_put_update_delete() {
    let db = Db::open_in_memory().unwrap();
    let id = db.add_to_library(5, &manga("/t", "T"), &[]).unwrap();
    assert!(db.track(id, tm_db::ANILIST_SYNC_ID).unwrap().is_none());
    let t = tm_db::Track {
        id: 0,
        manga_id: id,
        sync_id: tm_db::ANILIST_SYNC_ID,
        remote_id: 30013,
        library_id: Some(9),
        title: "One Piece".into(),
        last_chapter_read: 3.0,
        total_chapters: 0,
        status: 1,
        score: 0.0,
        remote_url: "https://anilist.co/manga/30013".into(),
        start_date: 0,
        finish_date: 0,
    };
    let stored = db.put_track(&t).unwrap();
    assert_eq!(stored.remote_id, 30013);
    // Binding again replaces rather than adding a second row.
    db.put_track(&tm_db::Track {
        remote_id: 1,
        ..t.clone()
    })
    .unwrap();
    assert_eq!(db.tracks(id).unwrap().len(), 1);
    let row = db.track(id, tm_db::ANILIST_SYNC_ID).unwrap().unwrap();
    assert_eq!(row.remote_id, 1);
    db.update_track(row.id, Some(7.0), None, Some(8.5)).unwrap();
    let row = db.track(id, tm_db::ANILIST_SYNC_ID).unwrap().unwrap();
    assert_eq!(
        (row.last_chapter_read, row.status, row.score),
        (7.0, 1, 8.5)
    );
    db.delete_track(id, tm_db::ANILIST_SYNC_ID).unwrap();
    assert!(db.tracks(id).unwrap().is_empty());
}

#[test]
fn ebook_bookmarks_and_annotations_crud_and_tombstones() {
    let db = Db::open_in_memory().unwrap();
    let m = db
        .add_to_library(0, &manga("Dune.epub", "Dune"), &[ch("Dune.epub", "Dune")])
        .unwrap();
    db.set_media_type(m, tm_db::media_type::EBOOK, Some("epub"))
        .unwrap();
    let stored = db.manga(m).unwrap().unwrap();
    assert!(stored.is_ebook());
    assert_eq!(stored.ebook_format.as_deref(), Some("epub"));

    let c_id = db.chapters(m).unwrap()[0].id;
    let loc = r#"{"spineIndex":1,"charOffset":42,"fraction":0.25}"#;
    let bm = db
        .upsert_ebook_bookmark(&tm_db::NewEbookBookmark {
            manga_id: m,
            chapter_id: c_id,
            locator: loc,
            label: "Chapter 2",
            excerpt: "Fear is the mind-killer.",
            created_at: 1_000,
            modified_at: 1_000,
            deleted_at: None,
        })
        .unwrap();
    assert_eq!(db.ebook_bookmarks(m).unwrap().len(), 1);
    assert_eq!(db.ebook_bookmarks_for_chapter(c_id).unwrap().len(), 1);

    // Older modified_at is ignored; newer overwrites.
    db.upsert_ebook_bookmark(&tm_db::NewEbookBookmark {
        manga_id: m,
        chapter_id: c_id,
        locator: loc,
        label: "Stale",
        excerpt: "",
        created_at: 500,
        modified_at: 500,
        deleted_at: None,
    })
    .unwrap();
    assert_eq!(db.ebook_bookmarks(m).unwrap()[0].label, "Chapter 2");

    db.soft_delete_ebook_bookmark(bm.id, 2_000).unwrap();
    assert!(db.ebook_bookmarks(m).unwrap().is_empty());

    let ann = db
        .upsert_ebook_annotation(&tm_db::NewEbookAnnotation {
            sync_uuid: "ann-uuid-1",
            manga_id: m,
            chapter_id: c_id,
            locator_start: r#"{"spineIndex":1,"charOffset":10,"fraction":0.1}"#,
            locator_end: r#"{"spineIndex":1,"charOffset":30,"fraction":0.12}"#,
            selected_text: "I must not fear.",
            note: "Litany",
            color: "yellow",
            created_at: 1_000,
            modified_at: 1_000,
            deleted_at: None,
        })
        .unwrap();
    assert_eq!(ann.color, "yellow");
    assert_eq!(db.ebook_annotations(m).unwrap().len(), 1);

    db.update_ebook_annotation("ann-uuid-1", "Updated note", "blue", 1_500)
        .unwrap();
    let updated = db.ebook_annotation_by_uuid("ann-uuid-1").unwrap().unwrap();
    assert_eq!(updated.note, "Updated note");
    assert_eq!(updated.color, "blue");

    db.soft_delete_ebook_annotation("ann-uuid-1", 2_500)
        .unwrap();
    assert!(db.ebook_annotations(m).unwrap().is_empty());
    assert_eq!(
        db.ebook_annotation_by_uuid("ann-uuid-1")
            .unwrap()
            .unwrap()
            .deleted_at,
        Some(2_500)
    );
}
