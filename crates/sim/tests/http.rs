//! The HTTP mode, asked by the client that the application uses.

#![cfg(feature = "http")]
#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use api::request::*;
use api::{Client, DateRange, Host, Id, InstantRange, NetError, Reply, Request, Timeouts, Token};
use common::*;
use jiff::{Timestamp, ToSpan};
use sim::http::{Options, Server};
use sim::{Fault, Rng, Sim};

fn serve(sim: Sim) -> (Server, Client) {
    let server = Server::start(sim, Options::default()).unwrap();
    let client = client(&server, "sim-token");
    (server, client)
}

fn client(server: &Server, token: &str) -> Client {
    let host: Host = server.url().parse().unwrap();
    Client::new(host, &Token::new(token), Timeouts::default()).unwrap()
}

/// Sends a request, and asks a copy of the simulator the same directly.
async fn ask_both(server: &Server, client: &Client, request: &Request) -> Reply {
    let mut copy = server.sim().clone();
    let answer = client.send(request).await;
    let at = server.sim().log().entries().last().unwrap().at;
    copy.advance_to(at);
    let expected = copy.handle(request);
    match (&answer, &expected) {
        // The page of a proxy has no text that is worth keeping.
        (
            Err(NetError::Status { code, error: None, .. }),
            Err(NetError::Status { code: same, error: None, .. }),
        ) => assert_eq!(code, same),
        _ => assert_eq!(answer, expected, "{request:?}"),
    }
    assert_eq!(server.sim().world().tasks(), copy.world().tasks(), "{request:?}");
    answer.unwrap_or(Reply::Deleted)
}

/// Every request that only reads, about items that exist.
#[expect(clippy::disallowed_methods, reason = "the server under test runs in real time")]
fn reads(sim: &Sim, save_to: PathBuf) -> Vec<Request> {
    let world = sim.world();
    let task = world.tasks().remove(0).id;
    let folder = world.folders().into_iter().find(|row| row.project.is_some()).unwrap().id;
    let space = world.spaces().remove(0).id;
    let me = world.me().clone();
    let (task_item, folder_item) = (Item::Task(task.clone()), Item::Folder(folder.clone()));
    let links = world.dependencies().into_iter().map(|row| row.id).take(3).collect();
    let comments: Vec<Id> = world.comments().into_iter().map(|row| row.id).take(3).collect();
    let files = world.attachments();
    let image = files.iter().find(|file| {
        file.content_type.as_deref().is_some_and(|content| content.starts_with("image/"))
    });
    let (file, image) = (files[0].id.clone(), image.unwrap().id.clone());
    let times = world.timelogs().into_iter().map(|row| row.id).take(3).collect();
    let approvals = world.approvals().into_iter().map(|row| row.id).take(3).collect();
    let ever = InstantRange::since(Timestamp::UNIX_EPOCH);
    let now = Timestamp::now();
    let lately = InstantRange { start: Some(now - (24 * 5).hours()), end: Some(now) };
    let schedules = sim.clone().handle(&Request::ListWorkSchedules { with_users: false });
    let Ok(Reply::WorkSchedules(schedules)) = schedules else { unreachable!() };
    let schedule = schedules[0].id.clone();
    let listed = TaskQuery {
        title: Some("a & b = ü".into()),
        fields: TaskListField::ALL.to_vec(),
        ..all_tasks()
    };
    let everything = TaskQuery {
        page_size: Some(50),
        fields: TaskListField::ALL.to_vec(),
        plain_text_custom_fields: Some(true),
        ..all_tasks()
    };
    let folders = FolderQuery {
        updated_date: Some(ever),
        page_size: Some(5),
        fields: FolderListField::ALL.to_vec(),
        ..Default::default()
    };
    vec![
        Request::GetAccount { fields: AccountField::ALL.to_vec() },
        Request::ListContacts(ContactQuery { me: true, ..Default::default() }),
        Request::ListContacts(ContactQuery { deleted: Some(true), ..Default::default() }),
        Request::GetContacts { ids: vec![me.clone()], fields: ContactField::ALL.to_vec() },
        Request::ListWorkflows { space: None },
        Request::ListWorkflows { space: Some(space.clone()) },
        Request::ListCustomFields { space: None },
        Request::ListCustomFields { space: Some(space.clone()) },
        Request::ListCustomItemTypes { space: None, with_deleted: true },
        Request::ListColors,
        Request::ListSpaces(SpaceQuery { fields: SpaceField::ALL.to_vec(), ..Default::default() }),
        Request::ListFolders { scope: FolderScope::Account, query: Default::default() },
        Request::ListFolders { scope: FolderScope::Account, query: folders },
        Request::ListFolders {
            scope: FolderScope::Space(space.clone()),
            query: Default::default(),
        },
        Request::ListFolders {
            scope: FolderScope::Folder(folder.clone()),
            query: Default::default(),
        },
        Request::GetFolders { ids: vec![folder.clone()], fields: FolderField::ALL.to_vec() },
        list(listed),
        list(everything.clone()),
        Request::ListTasks {
            scope: TaskScope::Space { id: space, descendants: true },
            query: everything.clone(),
        },
        Request::ListTasks {
            scope: TaskScope::Folder { id: folder.clone(), descendants: false },
            query: everything,
        },
        Request::GetTasks { ids: vec![task.clone()], fields: TaskField::ALL.to_vec() },
        Request::ListDependencies { of: task_item.clone() },
        Request::ListDependencies { of: folder_item.clone() },
        Request::GetDependencies { ids: links },
        Request::ListRecentComments(RecentCommentQuery {
            created_date: Some(lately),
            ..Default::default()
        }),
        Request::ListComments { of: task_item.clone(), query: Default::default() },
        Request::ListReplies { comment: comments[0].clone() },
        Request::GetComments { ids: comments, query: Default::default() },
        Request::ListRecentAttachments { created: lately, versions: true },
        Request::ListAttachments { of: task_item.clone(), versions: false },
        Request::GetAttachments { ids: vec![file.clone()], versions: true },
        Request::DownloadAttachment { id: file, save_to: save_to.clone() },
        Request::DownloadPreview { id: image, size: PreviewSize::W200, save_to },
        Request::ListRecentApprovals(Default::default()),
        Request::ListApprovals { of: folder_item },
        Request::GetApprovals { ids: approvals },
        Request::ListTimelogs {
            scope: TimelogScope::Contact(me.clone()),
            query: Default::default(),
        },
        Request::ListTimelogs { scope: TimelogScope::Folder(folder), query: Default::default() },
        Request::GetTimelogs { ids: times, plain_text: true },
        Request::ListTimelogCategories,
        Request::ListWorkSchedules { with_users: true },
        Request::ListScheduleExclusions { schedule, range: DateRange::default() },
        Request::ListUserExclusions(UserExclusionQuery {
            date_range: Some(DateRange::default()),
            user_ids: vec![me],
        }),
    ]
}

#[tokio::test]
async fn every_read_is_the_same_over_http() {
    let sim = Sim::generated(7, 400);
    let folder = tempfile::tempdir().unwrap();
    let requests = reads(&sim, folder.path().join("saved"));
    let (server, client) = serve(sim);
    for request in requests {
        let before = server.sim().requests();
        ask_both(&server, &client, &request).await;
        let sim = server.sim();
        assert_eq!(sim.requests(), before + 1);
        assert!(sim.log().entries().last().unwrap().result.is_ok(), "{request:?}");
    }
}

#[tokio::test]
async fn random_requests_do_the_same_over_http() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("ä name.txt");
    std::fs::write(&file, "content").unwrap();
    let (server, client) = serve(Sim::generated(8, 60));
    let mut rng = Rng::new(8);
    for _ in 0..300 {
        let mut request = random_request(&mut rng, &server.sim());
        if let Request::UploadAttachment { source, .. } = &mut request {
            source.clone_from(&file);
        }
        ask_both(&server, &client, &request).await;
    }
    assert!(server.sim().log().effects().len() > 100);
}

#[tokio::test]
async fn a_file_goes_up_and_comes_back() {
    let (sim, ids) = Sim::small();
    let (server, client) = serve(sim);
    let folder = tempfile::tempdir().unwrap();
    let (source, copy) = (folder.path().join("source"), folder.path().join("copy"));
    let content: Vec<u8> = (0..200_000u32).map(|number| number as u8).collect();
    std::fs::write(&source, &content).unwrap();

    let to = UploadTarget::Task(ids.sand.clone());
    let upload = Request::UploadAttachment { to, file_name: "Größe 100%.bin".into(), source };
    let Reply::Attachments(files) = client.send(&upload).await.unwrap() else { unreachable!() };
    assert_eq!(files[0].name.as_deref(), Some("Größe 100%.bin"));
    let id = files[0].id.clone();
    let download = Request::DownloadAttachment { id: id.clone(), save_to: copy.clone() };
    let size = content.len() as u64;
    assert_eq!(client.send(&download).await, Ok(Reply::Saved { size }));
    assert_eq!(std::fs::read(&copy).unwrap(), content);

    // The public link needs no token.
    let link = client.send(&Request::GetAttachmentUrl { id }).await.unwrap();
    let Reply::AttachmentUrls(links) = link else { unreachable!() };
    let path = links[0].url.strip_prefix(&server.url()).unwrap();
    let answer = raw(&server, &format!("GET {path} HTTP/1.1\r\n"));
    assert!(answer.starts_with("HTTP/1.1 200"));
}

#[tokio::test]
async fn faults_look_as_they_do_from_outside() {
    let (sim, ids) = Sim::small();
    let (server, client) = serve(sim);
    let request = retitle(&ids.sand, "New title");
    let title = |server: &Server| task(&server.sim(), &ids.sand).title.unwrap();

    for fault in [Fault::NotSent, Fault::RequestLost] {
        server.sim().faults().next(fault);
        let error = client.send(&request).await.unwrap_err();
        assert!(error.outcome_unknown(), "{fault:?} gave {error:?}");
        assert_eq!(title(&server), "Sand the hull");
    }
    server.sim().faults().next(Fault::AnswerLost);
    assert!(client.send(&request).await.unwrap_err().outcome_unknown());
    assert_eq!(title(&server), "New title");

    let wait = Duration::from_secs(7);
    server.sim().faults().next(Fault::TooManyRequests { retry_after: Some(wait) });
    let Err(NetError::Status { code: 429, retry_after, .. }) = client.send(&request).await else {
        unreachable!()
    };
    assert_eq!(retry_after, Some(wait));

    server.sim().faults().next(Fault::HtmlPage { code: 502, applied: false });
    let answer = client.send(&request).await;
    assert!(matches!(answer, Err(NetError::Status { code: 502, error: None, .. })));

    let time = Duration::from_millis(300);
    server.sim().faults().next(Fault::Slow(time));
    let started = Instant::now();
    client.send(&request).await.unwrap();
    assert!(started.elapsed() >= time);
}

/// Sends the first lines of a request and returns the whole answer.
fn raw(server: &Server, head: &str) -> String {
    let mut stream = TcpStream::connect(server.address()).unwrap();
    write!(stream, "{head}Host: sim\r\nConnection: close\r\n\r\n").unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).unwrap();
    String::from_utf8_lossy(&answer).into_owned()
}

#[tokio::test]
async fn strangers_and_mistakes_are_refused() {
    let (server, _) = serve(Sim::small().0);
    let contacts = Request::ListContacts(Default::default());
    assert_eq!(code(client(&server, "other").send(&contacts).await), 401);
    assert!(raw(&server, "GET /api/v4/contacts HTTP/1.1\r\n").contains("not_authorized"));

    let get = |path: &str| {
        raw(&server, &format!("GET {path} HTTP/1.1\r\nAuthorization: Bearer sim-token\r\n"))
    };
    assert!(get("/api/v4/contacts?me=true").contains(r#""kind":"contacts""#));
    assert!(get("/api/v4/contacts?mee=true").contains("invalid_parameter"));
    assert!(get("/api/v4/nothing").contains("method_not_found"));
    assert!(get("/somewhere").starts_with("HTTP/1.1 404"));
    // None of the mistakes reached the simulator.
    assert_eq!(server.sim().requests(), 1);
}
