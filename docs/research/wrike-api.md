# Wrike REST API v4: implementation contract

Compiled 2026-12-21 for the typed models, the HTTP client and the fake server. No live calls were made for this document. All ids, names and dates in samples are invented.

## 0. How to read this

### Sources and claim labels

| Label | Meaning |
|---|---|
| (none) | In the current official docs. Slugs are listed per section: `X` means `https://developers.wrike.com/reference/X` (append `.md` for the OpenAPI JSON), `docs/X` means `https://developers.wrike.com/docs/X`. |
| **[2019]** | Official docs as archived on 2019-12-08 (`web.archive.org/web/20191208061121/https://developers.wrike.com/documentation/api/methods/copy-folder`; the page embeds every v4 method, model and recorded example). Official but old. It is the only official source for the full folder model, field optionality and the upload headers. |
| **[Postman]** | Official Postman collection, linked from `docs/overview`, exported 2023. |
| **UNVERIFIED** | Not in any official doc. The reason follows: *observed* (seen by this project's prototype), *community* (Wrike forum or third-party repo), *inferred* (from official examples), or *unknown*. |

Advice on how our client should behave ("send", "store", "do not") is our own design choice, not a Wrike statement.

"P*n*" points to an experiment in [section 20](#20-unknown-needs-a-live-probe).

### Notation in parameter lists

- `name*` is required. Everything else is optional.
- `:J` means the value is JSON text (array or object). Otherwise the raw scalar is sent.
- `Range<Instant>`, `Range<LocalDate>`, `Range<LocalDateTime>` are defined in section 3.
- "fields" lists the exact allowed values of the `fields:J` array for that endpoint.

### Rules for typed models

1. Make every response field `Option`/`#[serde(default)]` except `id`. Absent and `null` mean the same on reads unless stated.
2. Deserialize every enum with an `Unknown(String)` fallback. The enums have grown over time (`DarkRed`, `Whiteboard`, `Workmate`, `Locked` are all later additions).
3. Ignore unknown fields. The server returns undocumented ones: `children` in the folder tree, `attachmentIds` on comments, `reviewId` on approvals [2019].
4. Keep ids as opaque strings (section 2).
5. The OpenAPI page for folders documents only the small tree model. Use section 5 instead.

## 1. Transport

Sources: `docs/overview`, `docs/oauth-20-authorization`, `docs/errors-api-reference-v4`, `docs/faq`.

### Hosts

Base URL is `https://<host>/api/v4`. The host depends on the data center that stores the account.

| Host | Source |
|---|---|
| `www.wrike.com` | OpenAPI `servers` |
| `app-us2.wrike.com` | OpenAPI `servers` |
| `app-eu.wrike.com` | OpenAPI `servers`, FAQ |
| `app-ap.wrike.com` | FAQ (Australia) |

- OAuth: use `host` from the token response.
- Permanent token: the documented way to find the host is to read it from the browser address bar while using Wrike. No discovery endpoint is documented. Make the host a setting.
- A wrong host returns the same `401 not_authorized` as a bad token. An auth error message must mention both causes.
- Do not hard-code a closed list of hosts. Restrict configuration to `https` and `*.wrike.com` before sending a token (our rule, not Wrike's).

### Authentication

Header: `Authorization: bearer <token>`. The `access_token` query parameter also works but leaks into logs; do not use it.

**Permanent token.** Created in the App Console (`https://www.wrike.com/appconsole.htm?#/api`), shown once, never expires, acts as the user with access to all data the user can see. Which scopes it covers for the `am*` endpoints is UNVERIFIED (unknown, P20).

**OAuth 2.0.** Authorization code flow only.

| Step | Call |
|---|---|
| Authorize | `https://login.wrike.com/oauth2/authorize/v4?client_id=…&response_type=code[&redirect_uri=…][&state=…][&scope=…]` |
| Exchange | `POST https://login.wrike.com/oauth2/token`, form body: `client_id`, `client_secret`, `grant_type=authorization_code`, `code`, and `redirect_uri` if it was sent in the first step |
| Refresh | same URL, form body: `client_id`, `client_secret`, `grant_type=refresh_token`, `refresh_token`, optional `scope` |

- `scope` is comma-delimited and case-sensitive.
- The code lives 10 minutes, the access token 1 hour.
- Refresh returns a new refresh token and invalidates the old one. Persist the new one before using the new access token, and never refresh from two tasks at once.
- `expires_in` is a **string** in the documented sample (`"3600"`). Accept string or number.
- The docs contradict themselves about the refresh host: the text says to use the `host` base URL, the example uses `login.wrike.com`. UNVERIFIED which is required (P21).
- Redirect URIs must be HTTPS. The OAuth page says `https://localhost` for local development, the FAQ says `http://localhost` is allowed. PKCE is not mentioned, and `client_secret` is mandatory.

Tokens of both kinds are revoked when the user revokes them, resets their password or is deactivated, when an admin uses "Log in as this user", or when the account's password policy changes. Treat a `401` at any time as "ask for a new token", not as fatal.

**Scopes.** `Default`, `wsReadOnly`, `wsReadWrite` cover spaces, folders, tasks, comments, attachments, dependencies, timelogs, approvals, forms, blueprints, contacts, custom fields and reading workflows. The exceptions:

| Endpoints | Scope needed (any of) |
|---|---|
| create or update workflows | `amReadWriteWorkflow` |
| `/users` read / write | `amReadOnlyUser`, `amReadWriteUser` / `amReadWriteUser` |
| `/groups` read / write | `amReadOnlyGroup`, `amReadWriteGroup` / `amReadWriteGroup` |
| `/invitations` read / write | `amReadOnlyInvitation`, `amReadWriteInvitation` / `amReadWriteInvitation` |
| work schedules and all exclusions, read / write | `amReadOnlyWorkSchedule`, `amReadWriteWorkSchedule` / `amReadWriteWorkSchedule` |
| `/access_roles`, `/user_types` | `amReadOnlyAccessRole` |
| `/placeholders`, `/jobroles` read | `amReadOnlyUser`, `amReadWriteUser` |

### Request encoding

- GET and DELETE: everything in the query string.
- POST and PUT: the OpenAPI spec declares every parameter as `in: query` and defines no request body. The archived official curl examples send the same parameters as an `application/x-www-form-urlencoded` body (`curl -d`) [2019]. **Use the form body**: it avoids URL length limits and keeps content out of URL logs.
- JSON request bodies are shown only in the webhook docs. For other endpoints UNVERIFIED (unknown, P1). Do not use them.
- Scalars (string, enum, number, boolean, id, date) are sent raw, not JSON-quoted: `title=New title`, `importance=High`, `rescheduleDate=2026-03-02`.
- Arrays and objects are sent as JSON text and then percent-encoded. `customFields=[{"id":"X","value":"a"}]` becomes `customFields=%5B%7B%22id%22…`.
- Some official samples use unquoted arrays (`fields=[recurrent,attachmentCount]`) or a bare scalar for an array parameter (`status=Active`). Both appear to be tolerated. Always emit strict JSON.
- Custom field values are JSON strings inside JSON, so collection values are double-encoded (section 9).
- Id lists in **paths** are comma-separated: `/tasks/ID1,ID2`. Percent-encode each id, not the commas. Id lists in **parameters** are JSON arrays.
- Any request may carry `state=<string>`; it is echoed as `state` in the response.
- Clients that cannot send PUT or DELETE may use GET with `method=PUT`. We do not need it.

```http
PUT /api/v4/tasks/IEAEXMPLKQ000001 HTTP/1.1
Host: www.wrike.com
Authorization: bearer <token>
Content-Type: application/x-www-form-urlencoded

title=Draft%20outline&dates=%7B%22type%22%3A%22Planned%22%2C%22start%22%3A%222026-03-02%22%2C%22due%22%3A%222026-03-04%22%7D
```

### Response envelope

```json
{
  "kind": "tasks",
  "nextPageToken": "EXAMPLETOKEN",
  "responseSize": 2310,
  "data": []
}
```

- `kind` names the entity. `data` is always an array, also for single objects.
- `nextPageToken` and `responseSize` appear at the top level [Postman]; the OpenAPI envelope omits them.
- Attachment download and preview return raw bytes, not the envelope.
- Creates and updates return the full object. `DELETE` on tasks, folders, approvals, work schedules and exclusions returns the object. `DELETE` on comments, attachments, timelogs and dependencies returned `"data": []` in the archived examples [2019].

`kind` values seen in archived examples: `accounts`, `contacts`, `groups`, `workflows`, `customfields`, `folders`, `folderTree`, `tasks`, `comments`, `dependencies`, `timelogs`, `timelogCategories`, `attachments`, `url`, `ids`, `colors`, `spaces`, `approvals`, `asyncJob` [2019]. The current `ResponseKind` enum also has `users`, `customItemTypes`, `workschedules`, `workscheduleExclusions`, `workscheduleUserExclusions`, `requestForms`, `request`, `requestFormPrefill`, `folderBlueprintTree`, `folderBlueprint`, `taskBlueprintTree`, `taskBlueprint`, `invitations`, `placeholders`, `jobroles`, `version`. Only `folders` versus `folderTree` changes how `data` is parsed, so do not reject an unexpected `kind`.

### Errors

```json
{ "error": "not_authorized", "errorDescription": "Access token is unknown or invalid" }
```

The retry column is our policy. Wrike documents only "use retries with exponential backoff" for 429.

| HTTP | `error` | Documented meaning | Retry? |
|---|---|---|---|
| 400 | `invalid_request` | Wrong HTTP method, or critical data absent or malformed | No |
| 400 | `invalid_parameter` | Parameter name or value invalid. Includes ids of the wrong kind | No. For an id list, split it (section 19) |
| 400 | `parameter_required` | Required parameter absent | No |
| 401 | `not_authorized` | Token invalid, malformed or expired, or wrong host | OAuth: refresh once, then retry once. Permanent token: stop and ask |
| 403 | `access_forbidden` | No access to the entity | No |
| 403 | `not_allowed` | Not allowed by license, quota or permission | No |
| 404 | `resource_not_found` | Entity not found | No. For a cached id, treat it as gone or no longer visible |
| 404 | `method_not_found` | No such API method | No |
| 429 | `too_many_requests` | IP or token exceeded 400 requests per minute | Yes, any method, backoff |
| 429 | `rate_limit_exceeded` | Rate limit exceeded, try later | Yes, any method, backoff |
| 500 | `server_error` | Server-side error | GET: yes. Writes: see below |

- Handle other 5xx, timeouts and non-JSON error bodies like `server_error`.
- PUT requests that only set absolute values can be repeated. `priorityBefore`/`priorityAfter` can be repeated too, as long as the anchor has not moved.
- A POST with an unknown outcome must not be repeated blindly; it may create a duplicate. For tasks and folders, add a unique `metadata` entry on create and look it up with the `metadata` filter before retrying. Metadata is private to one API application.

### Rate limits

Sources: `docs/faq`, `docs/errors-api-reference-v4`.

- 400 requests per minute per IP **or** per access token, "estimated on per-second basis". That is roughly 6 to 7 per second, so a burst may be refused even when the minute total is low. Use a token bucket, not a per-minute counter.
- Separate overload protection can also return 429 for expensive requests.
- No `Retry-After` or remaining-quota header is documented. Honor `Retry-After` if present, otherwise back off exponentially with jitter from 1 s (P2).
- For folders and projects the previous official page says "In order to maintain data integrity, it is not possible to run more than one operations in parallel" (archived 2025-11-18, `/api/v4/folders-projects/`). Serialize folder and project **writes**.
- `POST /batch` runs up to 100 creates as one call (section 15).

## 2. Identifiers

Sources: `docs/new-changes-in-api-ids-internal-structure-v4`, `getidsempty`.

- Up to 256 characters from `a-z A-Z 0-9 - _ : . =`. Compare only for equality. Do not lowercase, slice, sort by meaning or infer the type from a prefix. Ids created since 2025-07-01 may use a newer format, also for tasks, folders, spaces, dependencies and blueprints.
- Archived samples contain dependency ids that look like two task ids joined. Do not build or parse them.
- A project is a folder with a `project` object. It uses a folder id.
- A space is also a folder in the tree: the space id appears as a folder id under the root in the archived tree example [2019], and the official collection calls `/folders/{spaceId}/folders` [Postman].
- Users, groups and invitations share the contact id space in most parameters.

`GET /ids`: `type*`, `ids*:J` (max 1000) converts numeric v2 ids, such as the number in `https://www.wrike.com/open.htm?id=123456`. Unknown numbers are missing in the answer; one above 2147483647 gives 400 for the whole list (seen with `ApiV2Attachment`, 2026-12-23).

- `type`: `ApiV2Account`, `ApiV2User`, `ApiV2Folder`, `ApiV2Task`, `ApiV2Comment`, `ApiV2Attachment`, `ApiV2Timelog`, `ApiV2RequestForm`.
- Response items: `{ "id": "IEAEXMPLKQ000001", "apiV2Id": "123456" }`. Order is not guaranteed; match on `apiV2Id`.
- Use `ApiV2Folder` for projects and spaces: UNVERIFIED (inferred).
- To resolve a pasted link of unknown kind, `GET /tasks?permalink=…` and `GET /folders?permalink=…` take the full link (exact match).
- There is no reverse endpoint. Read the number from the `permalink` field.

## 3. Dates, time zones, duration

Sources: `gettasksempty`, `puttaskssingle`, `getfoldersempty`, `getworkschedulesempty`.

| Kind | Wire format | Used in |
|---|---|---|
| Instant | `yyyy-MM-dd'T'HH:mm:ss'Z'` (UTC, whole seconds) | `createdDate`, `updatedDate`, `completedDate`, project `completedDate` |
| Local date-time | `yyyy-MM-dd'T'HH:mm:ss`, **no zone**, time optional on input | task `dates.start`, `dates.due` |
| Local date | `yyyy-MM-dd` | project `startDate`/`endDate`, `trackedDate`, approval `dueDate`, exclusions |

Filter objects:

| Type | Shape | Format |
|---|---|---|
| `Range<Instant>` | `{"start"?, "end"?}` | Instant |
| `Range<LocalDate>` | `{"start"?, "end"?, "equal"?}` | Local date |
| `Range<LocalDateTime>` | `{"start"?, "end"?, "equal"?}` | Local date-time, time optional |

- Ranges are called "semi-open" in [2019]. Assume `start` inclusive and `end` exclusive; the side is UNVERIFIED (inferred, P3). Overlap incremental windows by a few seconds and deduplicate.
- Send instants without milliseconds.
- **Do not convert task dates between time zones.** Store them as `NaiveDateTime`. Which zone the server uses when a date meets an instant ("due today", `completedDate` filters on folders) is UNVERIFIED (unknown, P4). `Contact.timezone` gives the user's zone.
- When only a date is sent, archived examples return `T09:00:00` for start and `T17:00:00` for due [2019]. Whether those hours follow the work schedule is UNVERIFIED (P5).

### Task `dates` object

| Field | Type | Rules |
|---|---|---|
| `type` | `Backlog`, `Milestone`, `Planned` | |
| `start` | local date-time | Planned only. When sending `start`, always include `due` or `duration` |
| `due` | local date-time | Planned and Milestone. Sending `due` alone makes the task a **milestone** |
| `duration` | number, minutes | Planned; optional on Backlog. One day is 480 minutes. Range [0, 1800000); at least 1 for Planned without `due` |
| `workOnWeekends` | bool, optional | Weekends count in scheduling |

`start` and `due` must be in [1970-01-01, 2100-01-01).

- `duration` counts **working** time, not elapsed time. Archived example: Friday to Monday, no weekends, returns 960 (two days) [2019]. With `workOnWeekends: true` the same span should be 1920: UNVERIFIED (inferred, P5).
- Account `workDays` are "used in task duration computation". A task may also carry its own `workScheduleId`, and schedules have exceptions. So a client-side duration is a preview; take the server's value from the response.
- **Changing `duration` without re-sending `start` and `due` clears the dates.** Always send the full `dates` object: `type`, `start`, `due`, `workOnWeekends`, and `duration` only when it is the driver.
- If `due` and `duration` are both sent and disagree, which one wins is UNVERIFIED (P6).

| Goal | `dates` to send |
|---|---|
| Unschedule | `{"type":"Backlog"}` |
| Milestone | `{"type":"Milestone","due":"2026-03-04"}` |
| Fixed span | `{"type":"Planned","start":"2026-03-02","due":"2026-03-04"}` |
| Start plus length | `{"type":"Planned","start":"2026-03-02","duration":1440}` |

Projects have only `startDate` and `endDate` (local dates, `null` removes). They have no time, duration or weekend flag.

## 4. Pagination

Sources: `gettasksempty`, `getfoldersempty`, `gettimelogsempty`, `getapprovalsempty`, `getrequest_formsempty`, `gettask_blueprintsempty`, `getgroupsempty`, `docs/faq`.

1. Send the first request with `pageSize`.
2. While the response has `nextPageToken`, repeat the request with it. `pageSize` may be left out.
3. **Repeat `fields` on every page.** Without it, later pages lack the optional fields. We re-send every parameter; the docs say to do so for optional fields, and the staff guide says for all of them (community).
4. Stop when `nextPageToken` is absent.

The token "applies an offset". It is not a snapshot, so rows that move during the walk can be skipped or repeated. Deduplicate by id, and do not infer deletion from absence in a paged result.

| Endpoint | Page size | Token parameter | Token lifetime |
|---|---|---|---|
| `/tasks`, `/folders/{id}/tasks`, `/spaces/{id}/tasks` | max 1000 | `nextPageToken` | Not documented (P7) |
| `/folders`, `/folders/{id}/folders`, `/spaces/{id}/folders` | max 1000, folders mode only | `nextPageToken` | **1 hour** |
| `/timelogs` and scoped variants | 1 to 1000. Without `pageSize` everything comes in one response | `nextPageToken` | Not documented |
| `/approvals` | max not documented | `nextPageToken` (overrides other parameters) | Not documented |
| `/request_forms` | max 100 | `nextPageToken` | Not documented |
| `/task_blueprints` | max not documented; `limit` default 1000 is ignored when paging | `nextPageToken` | Not documented |
| `/groups` | max not documented | **`pageToken`** (overrides other parameters) | Not documented |
| `/comments` | no paging; `limit` default 1000 | none | |
| `/custom_item_types` | no paging; `limit` default 10000 | none | |
| contacts, custom fields, workflows, spaces, folder blueprints, by-task comments and attachments | no paging documented | none | |

Without `pageSize`, `GET /tasks` returns at most 1000 tasks (FAQ). Whether a token is then included is UNVERIFIED, so always send `pageSize=1000`. If an expired token is refused, restart the walk from page one; the error code is UNVERIFIED (P7).

**Ids per path.** The current docs allow 1000 ids for every by-id GET and 100 for bulk PUT. The 2019 docs and 2023 collection said 100 for both. 1000 ids make a URL of about 17 KB, and whether every front end accepts it is UNVERIFIED (P8). Start with 100 per GET and raise it after the probe.

## 5. Folders and projects

Sources: `getfoldersempty`, `getfolderssinglefolders`, `getspacessinglefolders`, `getfoldersmulti`, `postfolderssinglefolders`, `putfolderssingle`, `putfoldersmulti`, `deletefolderssingle`, `postcopy_foldersingle`, `postcopy_folder_asyncsingle`, plus [2019].

### Two list modes

`GET /folders`, `GET /folders/{folderId}/folders` and `GET /spaces/{spaceId}/folders` share one behavior.

| | Tree mode | Folders mode |
|---|---|---|
| Response `kind` | `folderTree` | `folders` |
| When | No filter parameter | `descendants=false`, or at least one filter such as `project=true` |
| Items | Small tree model | Full folder model, filtered |
| `fields` | Applies to filtered requests only [2019] | Honored |
| `pageSize`/`nextPageToken` | Not supported | Supported |
| Virtual roots | Includes root and recycle bin entries on `/folders` | Folders only |

- `deleted` selects root or recycle bin and does **not** change the mode. `GET /folders` returns at most 2 million items.
- Always branch on `kind`, not on what was requested.
- Build the tree from `childIds`. A folder can appear under several parents, and a child can be missing from the response when it is not shared with the user. Guard against cycles.
- To fetch the full model for all folders, some filter is needed. Use a wide `updatedDate` range, or two walks with `project=true` and `project=false`. That a wide `updatedDate` returns everything is UNVERIFIED (inferred, P9).

**List parameters** (all three endpoints unless noted): `permalink`, `descendants` (default `true`), `metadata:J`, `customFields:J` (array of filters, max 25), `customField:J` (deprecated), `updatedDate:J Range<Instant>`, `withInvitations`, `project` (true projects only, false folders only), `deleted` (not on `/folders/{id}/folders`), `contractTypes:J`, `plainTextCustomFields`, `customItemTypes:J` (max 1000, no standard types), `pageSize`, `nextPageToken`, `customStatuses:J`, `authors:J`, `owners:J`, `startDate:J`, `endDate:J`, `completedDate:J` (all `Range<LocalDateTime>`), `title` (contains, non-blank), `descriptionFormat` (`HTML` or `Markdown`), `fields:J`.

**fields** (list): `superParentIds`, `metadata`, `customItemTypeId`, `customFields`, `customColumnIds`, `contractType`, `description`, `attachmentCount`, `hasAttachments`, `briefDescription`, `space`; `/folders/{id}/folders` also has `finance`.

### Get by ids

`GET /folders/{id},{id}` (max 1000): `withInvitations`, `plainTextCustomFields`, `descriptionFormat`, `fields:J`.

**fields** (by id): `cascadingFields`, `accessRoles`, `customItemTypeId`, `customColumnIds`, `contractType`, `attachmentCount`, `briefDescription`, `finance`. The other fields in the table below come by default. Do not send a list-only value such as `description` here; it may be refused (P10).

### Folder model

The current OpenAPI schema lists only the fields marked T. The rest come from [2019] and from the `fields` enums.

| Field | Type | Notes |
|---|---|---|
| `id` | string | T |
| `title` | string | T |
| `color` | FolderColor, optional | T. Missing from default archived responses; one archived by-id example asked for it with `fields=["color"]`, which is not a documented value (P11) |
| `childIds` | string[] | T |
| `scope` | `WsRoot`, `RbRoot`, `WsFolder`, `RbFolder`, `WsTask`, `RbTask` | T. `Rb*` is the recycle bin |
| `project` | Project, optional | T. Present only on projects |
| `space` | bool | T, optional field |
| `customItemTypeId` | string | T, optional field |
| `accountId` | string | [2019] |
| `createdDate`, `updatedDate` | Instant | [2019] |
| `description` | string, HTML | Default by id; optional field in lists |
| `briefDescription` | string | Optional field |
| `sharedIds`, `parentIds`, `superParentIds` | string[] | [2019]. `superParentIds` is optional in lists |
| `hasAttachments` | bool | Default by id [2019]; optional field in lists |
| `attachmentCount` | number | Optional field |
| `permalink` | string | [2019] |
| `workflowId` | string | [2019] The folder's workflow |
| `metadata` | Metadata[] | Default by id [2019]; optional field in lists |
| `customFields` | CustomFieldValue[] | Default by id [2019]; optional field in lists |
| `customColumnIds` | string[] | Optional field. Custom fields shown as columns |

Key names for the `cascadingFields` and `accessRoles` options are not documented for folders. On tasks the first one is returned as `cascadingFieldSettings`.

**Project**

| Field | Type | Notes |
|---|---|---|
| `authorId` | string | |
| `ownerIds`* | string[] | |
| `status`* | `Green`, `Yellow`, `Red`, `Completed`, `OnHold`, `Cancelled`, `Custom` | |
| `customStatusId` | string | "Empty if status is not Custom" [2019] |
| `startDate`, `endDate` | Local date | |
| `createdDate`, `completedDate` | Instant | |
| `contractType` | `Billable`, `NonBillable` | Optional field |
| `finance` | `{budget, plannedCost, actualCost, plannedFees, actualFees: number, currency: string}` | Optional field |

```json
{
  "kind": "folders",
  "data": [{
    "id": "IEAEXMPLI4000010",
    "accountId": "IEAEXMPL",
    "title": "Garden shed",
    "createdDate": "2026-01-12T08:30:00Z",
    "updatedDate": "2026-02-03T14:05:41Z",
    "description": "Build plan",
    "sharedIds": ["KUAEXMP1"],
    "parentIds": ["IEAEXMPLI4000002"],
    "childIds": [],
    "superParentIds": [],
    "scope": "WsFolder",
    "hasAttachments": false,
    "permalink": "https://www.wrike.com/open.htm?id=1000010",
    "workflowId": "IEAEXMPLK4000001",
    "metadata": [],
    "customFields": [{ "id": "IEAEXMPLJU000001", "value": "North" }],
    "project": {
      "authorId": "KUAEXMP1", "ownerIds": ["KUAEXMP1"],
      "status": "Custom", "customStatusId": "IEAEXMPLJM000003",
      "startDate": "2026-03-02", "endDate": "2026-04-30",
      "createdDate": "2026-01-12T08:30:00Z"
    }
  }]
}
```

Tree mode item: `{ "id", "title", "color"?, "childIds", "scope", "project"?, "space"? }`. A legacy duplicate `children` array may also be present [2019].

### Create

`POST /folders/{parentId}/folders`. Use the account's `rootFolderId` for the account root.

`title*`, `description`, `shareds:J`, `metadata:J` (max 100), `customFields:J` (max 100), `customColumns:J`, `project:J`, `userAccessRoles`, `withInvitations`, `customItemTypeId`, `plainTextCustomFields`, `descriptionFormat`, `fields:J` (`customItemTypeId`, `contractType`).

`project` for create: `ownerIds`, `status`, `customStatusId`, `startDate`, `endDate`, `contractType`, `budget`. Sending `project` creates a project; without it, a folder. `project={}` for an empty project is UNVERIFIED (P12).

### Update

`PUT /folders/{id}`: `title`, `description`, `addParents:J`, `removeParents:J` (neither may contain the root or recycle bin), `addShareds:J`, `removeShareds:J`, `metadata:J` (max 100), `restore`, `customFields:J` (max 100, `null` value removes), `customColumns:J`, `clearCustomColumns`, `project:J`, `addAccessRoles`, `removeAccessRoles:J`, `withInvitations`, `convertToCustomItemType`, `plainTextCustomFields`, `descriptionFormat`, `fields:J` (`contractType`).

- The OpenAPI page marks `withInvitations` as required here. The archived example works without it [2019], so this looks like a documentation error (P13).
- An archived example passed the root folder id in `addParents` and succeeded, against the documented rule [2019]. Follow the rule.
- `project` for update: `ownersAdd`, `ownersRemove` (**not** `ownerIds`), `status`, `customStatusId`, `startDate`, `endDate` (`null` removes), `contractType`, `budget`.
- `project={…}` on a folder converts it to a project. `project=null` converts a project to a folder.
- Move = `addParents` and `removeParents` in one request.

`PUT /folders/{id},{id}` (max 100): only `customFields:J`, `convertToCustomItemType`, `project:J`, `fields:J` (`contractType`). No title or parent changes in bulk.

There is no documented parameter for folder color or sibling order, so both are read-only or unavailable.

### Delete

`DELETE /folders/{id}` moves the folder and all descendant folders and tasks to the recycle bin, "unless they have parents outside of deletion scope". The response is the folder with `scope: "RbFolder"` and `parentIds: [<recycleBinId>]` [2019]. After the call, re-read affected descendants, because some survive elsewhere.

### Copy

`POST /copy_folder/{id}` returns the new folder. `POST /copy_folder_async/{id}` returns an async job whose `result` is `{ "folderId": "…" }`.

`parent*`, `title*`, `titlePrefix`, `copyDescriptions` (true), `copyResponsibles` (true), `addResponsibles:J`, `removeResponsibles:J`, `copyCustomFields` (true), `copyCustomStatuses` (true), `copyStatuses` (true), `copyParents` (false), `rescheduleDate` (local date), `rescheduleMode` (`Start`, `End`), `entryLimit`; only the sync form has `plainTextCustomFields`.

- `entryLimit` defaults to 250 on free accounts and 500 on paid ones, which is also the maximum. The operation fails if the tree is larger.
- Only active tasks can be rescheduled. To reschedule all, combine with `copyStatuses=false`.
- Prefer the async form; a large copy can outlast an HTTP timeout and must not be retried blindly.
- There is no task copy endpoint.

## 6. Spaces

Sources: `getspacesempty`, `getspacessingle`, `postspacesempty`, `putspacessingle`, `deletespacessingle`.

| Method | Path | Parameters |
|---|---|---|
| GET | `/spaces` | `withArchived` (false), `userIsMember`, `withInvitations` (false), `title` (contains), `accessTypes:J`, `fields:J`: `members`, `workScheduleId` |
| GET | `/spaces/{id}` (one id) | `withInvitations`, `fields:J`: `members`, `workScheduleId`, `suggestedTaskWorkflows`, `suggestedProjectWorkflows` |
| POST | `/spaces` | `accessType*` (`Locked`, `Private`, `Public`), `title*`, `description`, `members:J` (max 1000), `guestRoleId`, `defaultProjectWorkflowId`, `suggestedProjectWorkflows:J` (max 100), `defaultTaskWorkflowId`, `suggestedTaskWorkflows:J`, `withInvitations`, `workScheduleId`, `fields:J` as by id |
| PUT | `/spaces/{id}` | `accessType` (`Private`, `Public` only), `title`, `description`, `membersAdd:J`, `membersUpdate:J`, `membersRemove:J` (user ids), `guestRoleId`, `defaultProjectWorkflowId`, `suggestedProjectWorkflowsAdd:J`, `suggestedProjectWorkflowsRemove:J`, `defaultTaskWorkflowId`, `suggestedTaskWorkflowsAdd:J`, `suggestedTaskWorkflowsRemove:J`, `withInvitations`, `workScheduleId`, `fields:J` as by id |
| DELETE | `/spaces/{id}` | none. Whether a space can be restored is UNVERIFIED |

**Space**: `id`, `title`, `avatarUrl`, `accessType` (`Locked`, `Personal`, `Private`, `Public`), `archived: bool`, `description`, `guestRoleId`, `defaultProjectWorkflowId`, `defaultTaskWorkflowId`, `suggestedProjectWorkflowIds`, `suggestedTaskWorkflowIds` (note: the `fields` names have no `Ids` suffix), `members: [{id*, accessRoleId*, isManager*}]`, `workScheduleId`.

Scoped lists below a space: `/spaces/{id}/folders`, `/tasks`, `/workflows`, `/customfields`, `/custom_item_types`, `/request_forms`, `/folder_blueprints`, `/task_blueprints`.

## 7. Tasks

Sources: `gettasksempty`, `getfolderssingletasks`, `getspacessingletasks`, `gettasksmulti`, `postfolderssingletasks`, `puttaskssingle`, `puttasksmulti`, `deletetaskssingle`, `docs/special-syntax`.

### Query

`GET /tasks`, `GET /folders/{folderId}/tasks`, `GET /spaces/{spaceId}/tasks`:

| Parameter | Type | Notes |
|---|---|---|
| `descendants` | bool | Only on the folder and space forms. Default not documented: always send it |
| `subTasks` | bool | Adds subtasks. Without it they are missing. Always send it |
| `title` | string | Contains |
| `status` | J: `Active`, `Completed`, `Deferred`, `Cancelled` | Status groups |
| `customStatuses` | J ids | |
| `importance` | `High`, `Normal`, `Low` | One value |
| `type` | `Backlog`, `Milestone`, `Planned` | One value |
| `startDate`, `dueDate` | J `Range<LocalDateTime>` | |
| `scheduledDate` | J `Range<LocalDate>` | Schedule intersects the interval. Give both ends |
| `createdDate`, `updatedDate`, `completedDate` | J `Range<Instant>` | |
| `authors`, `responsibles`, `responsiblePlaceholders` | J ids | Match any |
| `permalink` | string | Exact |
| `metadata` | J `{key, value?}` | |
| `customFields` | J filter[] | See section 9. `customField` is deprecated |
| `customItemTypes` | J ids, max 1000 | No standard type, no deleted types |
| `billingTypes` | J: `Billable`, `NonBillable` | |
| `sortField` | `CreatedDate`, `UpdatedDate`, `CompletedDate`, `DueDate`, `StartFinishInterval`, `Status`, `Importance`, `Title`, `LastAccessDate` | Default order UNVERIFIED (community: updated date, descending) |
| `sortOrder` | `Asc`, `Desc` | Default `Asc` [2019] |
| `limit` | number | |
| `pageSize`, `nextPageToken` | | Section 4 |
| `withInvitations`, `plainTextCustomFields` | bool | |
| `descriptionFormat` | `HTML`, `Markdown` | |
| `fields` | J | Below |

**fields** (query): `authorIds`, `responsibleIds`, `responsiblePlaceholderIds`, `followerIds` (also returns `followedByMe`), `sharedIds`, `parentIds`, `superParentIds`, `superTaskIds`, `subTaskIds`, `dependencyIds`, `description`, `briefDescription`, `customFields`, `customItemTypeId`, `metadata`, `hasAttachments`, `attachmentCount`, `recurrent`, `billingType`, `workScheduleId`, `effortAllocation`; the folder form also has `finance`.

Always returned [2019]: `id`, `accountId`, `title`, `status`, `importance`, `createdDate`, `updatedDate`, `completedDate` (completed tasks), `dates`, `scope`, `customStatusId`, `permalink`, `priority`.

There is no sort by `priority`. Sort locally for manual order.

### Get by ids

`GET /tasks/{id},{id}` (max 1000): `withInvitations`, `plainTextCustomFields`, `descriptionFormat`, `fields:J`.

**fields** (by id): `cascadingFields`, `customItemTypeId`, `billingType`, `attachmentCount`, `workScheduleId`, `responsiblePlaceholderIds`, `effortAllocation`, `recurrent`, `finance`. Everything else, including the full `description`, `parentIds`, `customFields` and `dependencyIds`, is returned by default ([2019] example). The two endpoints therefore need **different** `fields` lists.

Results may come in a different order from the request, as in the archived by-id examples for other entities. Match by id.

### Task model

| Field | Type | Notes |
|---|---|---|
| `id`, `accountId`, `title` | string | |
| `description` | string, HTML | Markdown if requested |
| `briefDescription` | string | |
| `parentIds` | string[] | Folders, projects or spaces that hold the task directly |
| `superParentIds` | string[] | Folders inherited from the parent task |
| `superTaskIds`, `subTaskIds` | string[] | A task can have several parent tasks |
| `sharedIds`, `authorIds`, `responsibleIds`, `responsiblePlaceholderIds`, `followerIds` | string[] | |
| `followedByMe` | bool | |
| `status` | `Active`, `Completed`, `Deferred`, `Cancelled` | Group of the custom status |
| `customStatusId` | string | |
| `importance` | `High`, `Normal`, `Low` | |
| `createdDate`, `updatedDate`, `completedDate` | Instant | |
| `dates` | Dates | Section 3 |
| `scope` | as folder scope | `WsTask` or `RbTask` |
| `hasAttachments`, `attachmentCount`, `recurrent` | bool, number, bool | Recurrence rules are not exposed |
| `permalink` | string | |
| `priority` | string | Order key, see below |
| `dependencyIds` | string[] | |
| `metadata` | Metadata[] | |
| `customFields` | CustomFieldValue[] | Unset fields are absent |
| `customItemTypeId` | string | |
| `billingType` | `Billable`, `NonBillable` | |
| `workScheduleId` | string | |
| `effortAllocation` | Effort | Below |
| `finance` | `{plannedCost, actualCost, plannedFees, actualFees: number, currency: string}` | |
| `cascadingFieldSettings` | `[{fieldId, systemField: bool, enabledBy, enabledAt}]` | Requested as `cascadingFields` |

**Effort**: `mode*` (`None`, `Basic`, `Flexible`, `FullTime`), `totalEffort`, `allocatedEffort` (minutes), `dailyAllocationPercentage`, `responsibleAllocation: [{userId | placeholderId, dailyAllocation: [{date: LocalDate, effortMinutes}]}]`.

**Metadata**: `{key, value}`. Key under 50 characters matching `[A-Za-z0-9_-]+`, value under 1000 characters. JSON `null` as value removes the entry.

```json
{
  "id": "IEAEXMPLKQ000001",
  "accountId": "IEAEXMPL",
  "title": "Order timber",
  "status": "Active",
  "customStatusId": "IEAEXMPLJM000001",
  "importance": "Normal",
  "createdDate": "2026-02-01T09:12:44Z",
  "updatedDate": "2026-02-02T10:00:03Z",
  "dates": { "type": "Planned", "duration": 1440, "start": "2026-03-02T09:00:00", "due": "2026-03-04T17:00:00" },
  "scope": "WsTask",
  "permalink": "https://www.wrike.com/open.htm?id=1000101",
  "priority": "00001000800000000000c300",
  "parentIds": ["IEAEXMPLI4000010"],
  "superTaskIds": [],
  "subTaskIds": ["IEAEXMPLKQ000002"]
}
```

### Create

`POST /folders/{folderId}/tasks`. This is the only documented create endpoint apart from `/batch`, blueprints and custom item types.

`title*`, `description`, `status`, `customStatus`, `importance`, `dates:J` (omitted means backlog), `shareds:J`, `parents:J` (extra folders), `responsibles:J`, `responsiblePlaceholders:J`, `followers:J`, `follow`, `priorityBefore`, `priorityAfter`, `superTasks:J`, `metadata:J` (max 100), `customFields:J` (max 100), `effortAllocation:J`, `billingType`, `withInvitations`, `customItemTypeId`, `plainTextCustomFields`, `workScheduleId`, `descriptionFormat`, `fields:J` (`customItemTypeId`, `billingType`, `workScheduleId`, `effortAllocation`, `responsiblePlaceholderIds`).

- `{folderId}` becomes a parent.
- **Pure subtask:** use the account's `rootFolderId` as `{folderId}` and pass `superTasks:["<parent task>"]`.
- With a normal folder id **and** `superTasks`, the task is both a direct child of the folder and a subtask [2019].

### Update

`PUT /tasks/{id}`: `title`, `description`, `status`, `customStatus`, `importance`, `dates:J`, `addParents:J`, `removeParents:J`, `addShareds:J`, `removeShareds:J`, `addResponsibles:J`, `removeResponsibles:J`, `addResponsiblePlaceholders:J`, `removeResponsiblePlaceholders:J`, `addFollowers:J`, `follow`, `priorityBefore`, `priorityAfter`, `addSuperTasks:J`, `removeSuperTasks:J`, `metadata:J` (max 100), `customFields:J` (max 100, `null` value removes), `restore`, `effortAllocation:J`, `setResponsibleAllocation:J`, `billingType`, `withInvitations`, `convertToCustomItemType`, `plainTextCustomFields`, `workScheduleId`, `descriptionFormat`, `fields:J` (`billingType`, `workScheduleId`, `effortAllocation`, `responsiblePlaceholderIds`).

- Relations are changed with `add…`/`remove…` deltas, not by sending the full list. There is no `removeFollowers`; `follow` covers only the current user, and whether `follow=false` unfollows is UNVERIFIED (P14).
- Update is a patch: parameters that are not sent stay unchanged. `dates` is the exception, because it acts on the whole object.
- `effortAllocation.responsibleAllocation` replaces all allocations. `setResponsibleAllocation` changes only the given entries. Both need `Flexible` mode.

**Status.** `customStatus` sets an exact status and is what a UI should use. `status` sets only the group; which status in the group results is UNVERIFIED (inferred: the workflow's first or standard one). `status` is not available on the Team plan. Whether a status outside the task's workflow is refused is UNVERIFIED (P15).

**Bulk.** `PUT /tasks/{id},{id}` (max 100): `description`, `descriptionFormat`, `customFields:J`, `effortAllocation:J`, `setResponsibleAllocation:J`, `convertToCustomItemType`, `addParents:J`, `removeParents:J`, `addResponsibles:J`, `removeResponsibles:J`, `addResponsiblePlaceholders:J`, `removeResponsiblePlaceholders:J`, `customStatus`. The same values apply to every task. **Not** available in bulk: `title`, `dates`, `importance`, `status`, super tasks, order, `restore`, `fields`. Whether one failure rejects the whole call is UNVERIFIED (P16).

### Parents and subtasks

- A task can live in several folders. Moving is `addParents` plus `removeParents` in one call. Neither may contain the recycle bin.
- What happens when the last parent is removed is UNVERIFIED (P17).
- To turn a task into a subtask: `addSuperTasks`, plus `removeParents` if it should leave its folder.
- `parentIds` is empty for a task that is only a subtask: UNVERIFIED (inferred). Locate such tasks through `superTaskIds`.

### Manual order

- `priorityBefore=<taskId>` puts the task before that one in the list, `priorityAfter=<taskId>` after it. Send one.
- `priority` is an opaque string, one per task (not per folder).
- **Sort `priority` descending.** In the archived examples a task created *before* an anchor with key `…a400` got `…a500`, and after being moved *after* the same anchor it got `…a200`. UNVERIFIED (inferred, P18). Compare as plain strings.
- Do not invent keys. After a reorder, take the new `priority` from the response. Whether neighbors can also be renumbered is UNVERIFIED (P18).

### Delete

`DELETE /tasks/{id}` (one id) moves the task to the recycle bin and returns it with `scope: "RbTask"`, `parentIds: [<recycleBinId>]` and with its `superTaskIds` and `dependencyIds` emptied [2019]. Restoring may therefore not bring relations back (P19).

## 8. Dependencies

Sources: `gettaskssingledependencies`, `posttaskssingledependencies`, `getdependenciesmulti`, `putdependenciessingle`, `deletedependenciessingle`, `getfolderssingledependencies`, `postfolderssingledependencies`, changelogs "introducing-project-dependencies-api" and "permission-checks-enforced-on-task-dependency-endpoints".

| Method | Path | Parameters |
|---|---|---|
| GET | `/tasks/{id}/dependencies` | |
| GET | `/folders/{id}/dependencies` | Id must be a project; folders and tasks are rejected |
| GET | `/dependencies/{id},{id}` (max 1000) | |
| POST | `/tasks/{id}/dependencies`, `/folders/{id}/dependencies` | `predecessorId` **or** `successorId`, `relationType*`, `lagTime` (default 0) |
| PUT | `/dependencies/{id}` | `relationType*`, `lagTime` (omitted keeps the current lag) |
| DELETE | `/dependencies/{id}` | |

**Dependency**: `id`, `predecessorId`, `successorId`, `relationType`, `lagTime` (minutes, positive is lag, negative is lead).

- The path entity is the other end. `POST /tasks/A/dependencies` with `successorId=B` creates A → B.
- The OpenAPI page marks both ids as required, but the text says only one may be given. Send exactly one.
- Both ends must be the same kind: two tasks or two projects.
- `relationType` is required on PUT even when only the lag changes. Predecessor and successor cannot be changed; delete and recreate.
- Creating an existing dependency is an error.

| `relationType` | Predecessor must be | Successor must be |
|---|---|---|
| `FinishToStart` | Planned or Milestone | Planned |
| `StartToStart` | Planned | Planned |
| `FinishToFinish` | Planned or Milestone | Planned or Milestone |
| `StartToFinish` | Planned | Planned or Milestone |

These date rules apply to tasks only. Project dependencies accept every type.

- Project lag is stored in whole days of 480 minutes. Partial days round away from zero: 1 to 480 becomes 480, -1 to -480 becomes -480. The limit is ±2147483520.
- Create, update and delete need the `TaskDatesAndDependenciesEdit` right on **both** tasks (`ProjectDatesEdit` on both projects). Without it: 403 `not_allowed`.
- Whether the server reschedules successors when a predecessor moves, and when that becomes visible, was measured (P22, section 22): at once, by the same number of working days. The response to the PUT contains only the edited task.

## 9. Custom fields

Sources: `getcustomfieldsempty`, `getcustomfieldsmulti`, `getspacessinglecustomfields`, `postcustomfieldsempty`, `putcustomfieldssingle`, `gettasksempty`, `docs/special-syntax`, plus [2019].

| Method | Path | Parameters |
|---|---|---|
| GET | `/customfields` | `applicableEntityTypes:J` (`WorkItem` default, `User`), `types:J`, `inheritanceTypes:J` (`All`, `Tasks`, `Projects`, `Folders`), `title`, `fields:J` (`dataUsageStatistics`, `addedToSpaces`) |
| GET | `/customfields/{id},{id}` (max 1000) | `applicableEntityTypes:J`, `fields:J` as above |
| GET | `/spaces/{id}/customfields` | same |
| POST | `/customfields` | `title*`, `type*`, `spaceId`, `sharing:J`, `shareds:J` (obsolete), `settings:J`, `description` |
| PUT | `/customfields/{id}` | `title`, `type`, `changeScope` (`Space`, `Account`), `spaceId`, `sharing:J`, `addShareds:J`, `removeShareds:J` (obsolete), `settings:J`, `addMirrors:J`, `removeMirrors:J`, `description` |

`DELETE /customfields/{id}` is described in the official collection as a hidden method that also destroys all stored values without recovery [Postman]. **Do not implement it.** Whether `/customfields` includes space-level fields is UNVERIFIED (P23).

### Definition

`id`, `accountId`, `title`, `type`, `description`, `spaceId` (space-level fields), `addedToSpaces`, `archived`, `archivedBy`, `archivedOn`, `sharedIds` (obsolete), `sharing`, `settings`, `dataUsageStatistics`.

`sharing`: `readerIds`, `writerIds` (`null` means everyone), `readerIds: []` means only via space membership; `spaceReaders`, `spaceWriters` (`Admin`, `Member`). Use it to disable editing when the user is not a writer.

`settings`:

| Field | Applies to | Values |
|---|---|---|
| `readOnly` | all, read only | bool. Honor it in the UI |
| `inheritanceType` | all | `All`, `Projects`, `Folders`; default `All` [2019] |
| `applicableEntityTypes` | all | `User`, `WorkItem` |
| `decimalPlaces` | Numeric, Percentage, Currency | default 2 [2019] |
| `useThousandsSeparator` | Numeric | default false [2019] |
| `currency` | Currency | ISO code, default `USD` [2019]: `USD EUR GBP RUB BRL AED ARS BYR CAD CLP COP CZK DKK HKD HUF INR IDR ILS JPY KRW MYR MXN NZD NOK PEN PHP PLN QAR RON SAR SGD ZAR SEK CHF TWD THB TRY UAH VND CNY AUD AMD BWP AZN` |
| `aggregation` | Text, Numeric, Percentage, Currency, Duration, Multiple, DropDown [2019] | `None`, `Sum`, `Average` |
| `values` | DropDown, Multiple | string[], option texts without colors |
| `options` | DropDown, Multiple | `[{value*, color?}]`, colors from section 17, table A |
| `optionColorsEnabled` | DropDown, Multiple | bool |
| `allowOtherValues` | DropDown | bool, default true [2019] |
| `contacts` | Contacts | allowed user ids |
| `allowTime` | Date, read only | bool |
| `timezone` | Date, read only | e.g. `America/New_York` |
| `linkToDatabaseInfo` | LinkToDatabase | `{dataHubDatabaseId*, allowMultipleEntries*, mirrorFields}` |
| `mirrorInfo` | mirror fields | `{dataHubFieldId*, linkToDatabaseCustomFieldId*}` |

- Options have **no ids**. A stored value is the option's text, so it must match exactly. What happens to stored values when an option is renamed is UNVERIFIED.
- The settings text speaks of "MultipleSelect" and "Users". The wire names are `Multiple` and `Contacts`.

### Values

On tasks, folders and contacts: `customFields: [{ "id": "<field id>", "value": "<string>" }]`. **`value` is always a JSON string**, whatever the type. Maximum 4000 characters. U+0000 is forbidden everywhere and U+0011 at the start. Escape per RFC 8259.

| `type` | Read and write encoding | Status |
|---|---|---|
| `Text` | HTML subset (section 16). With `plainTextCustomFields=true` tags are stripped on read | documented |
| `Multiple` | JSON array of option texts, **as a string**: `"value": "[\"Oak\",\"Pine\"]"` | documented for write; same on read (community) |
| `Contacts` | Comma-separated ids, `"KUAEXMP1, KUAEXMP2"`. Split on `,` and trim | documented for write; read UNVERIFIED |
| `DropDown` | Option text, `"North"` | string per schema; exact text UNVERIFIED (inferred) |
| `Checkbox` | `"true"` / `"false"` | UNVERIFIED |
| `Date` | `"2026-03-02"`; format with `allowTime` unknown | UNVERIFIED |
| `Numeric` | Plain decimal, `.` separator, no grouping: `"1250.5"` | UNVERIFIED |
| `Currency` | As Numeric, without symbol | UNVERIFIED |
| `Percentage` | Decimal; `"50"` or `"0.5"` for 50 % unknown | UNVERIFIED |
| `Duration` | Number; hours or minutes unknown | UNVERIFIED |
| `CalculatedNumeric`, `CalculatedDate` | Computed; do not write. Format unknown | UNVERIFIED |
| `LinkToDatabase` | Unknown. Show as read-only | UNVERIFIED |

All UNVERIFIED rows are settled by one probe (P24). Until then the client must keep the raw string next to any parsed value, show it unparsed if parsing fails, and leave Percentage and Duration read-only.

- Remove a value: `{"id": "…", "value": null}`. Omitting `value` had the same effect in an archived example [2019].
- Only the listed fields change; others keep their value.
- The server may not validate values against the field type (community). Validate in the client.
- Two fields can have the same title. Key everything by id.

### Filters

`customFields` query parameter: `[{ "id"*, "comparator", "value", "minValue", "maxValue", "values" }]`.

| Comparator | Extra parameter | Field types |
|---|---|---|
| `EqualTo` | `value` | all |
| `IsEmpty`, `IsNotEmpty` | none | all |
| `LessThan`, `LessOrEqualTo`, `GreaterThan`, `GreaterOrEqualTo` | `value` | numeric, text, dropdown, currency, percent, duration, date |
| `InRange`, `NotInRange` | `minValue`, `maxValue` | same |
| `Contains`, `StartsWith`, `EndsWith` | `value` | text, dropdown |
| `ContainsAll`, `ContainsAny` | `values` (array) | multiple select, contacts |

## 10. Workflows and custom statuses

Sources: `getworkflowsempty`, `getspacessingleworkflows`, `postworkflowsempty`, `putworkflowssingle`.

| Method | Path | Parameters |
|---|---|---|
| GET | `/workflows` | `fields:J` (`dataUsageStatistics`). **Account-wide workflows only** |
| GET | `/spaces/{id}/workflows` | same. Space workflows |
| POST | `/workflows` | `name*`, `description`. Creates "Active" and "Completed" statuses |
| PUT | `/workflows/{id}` | `name` (max 128), `description` (max 2000), `hidden`, `customStatus:J` (one status) |

**Workflow**: `id`, `name`, `description`, `standard`, `hidden`, `customStatuses[]`.

**CustomStatus**: `id*`, `name*` (max 128), `standardName*`, `color` (table A), `standard*` (default status), `group*` (`Active`, `Completed`, `Deferred`, `Cancelled`), `hidden*`.

- To add a status send `group`; to change one send `id`. Never both.
- No delete exists for workflows or statuses. Hide them.
- Load space workflows for every space, or some `customStatusId` values will not resolve.
- `hidden` statuses can still be set on existing tasks. Resolve them, but do not offer them.
- That array order is the display order is UNVERIFIED (inferred from examples).
- A project's status is a custom status too: `project.customStatusId`. The status list for a folder's items comes from `Folder.workflowId` [2019] or the space defaults.

## 11. Custom item types

Sources: `getcustom_item_typesempty`, `getspacessinglecustom_item_types`, `getcustom_item_typesmulti`, `postcustom_item_typessingleinstantiate`.

| Method | Path | Parameters |
|---|---|---|
| GET | `/custom_item_types`, `/spaces/{id}/custom_item_types` | `title`, `limit` (10000), `withDeleted` (false), `type` (`Project`, `Task`), `fields:J` (`dataUsageStatistics`) |
| GET | `/custom_item_types/{id},{id}` (max 1000) | `withDeleted`, `fields:J` |
| POST | `/custom_item_types/{id}/instantiate` | `title*`, and exactly one of `parentId` (folder) or `superTaskId` (task). Returns `{id, relatedType}` only |

**CustomItemType**: `id`, `title`, `description`, `relatedType` (`Project`, `Task`), `icon: {symbol*, version}`, `customFieldIds`, `spaceId`, `addedToSpaces`, `isDeleted`, `archivedBy`, `archivedOn`.

The account list contains types that "belong to the whole account"; query each space for the rest. Converting an existing item uses `convertToCustomItemType`. Standard task, project and folder type ids are not accepted in the `customItemTypes` filters.

## 12. Contacts, users, groups

Sources: `getcontactsempty`, `getcontactsmulti`, `putcontactssingle`, `getuserssingle`, `getgroupsempty`, `getgroupssingle`, `docs/oauth-20-authorization`.

| Method | Path | Parameters |
|---|---|---|
| GET | `/contacts` | `me`, `metadata:J`, `deleted`, `active`, `customFields:J`, `emails:J` (max 100), `name`, `types:J`, `fields:J` |
| GET | `/contacts/{id},{id}` (max 1000) | `metadata:J`, `types:J`, `fields:J` |
| PUT | `/contacts/{id}` | `metadata:J` (own contact), `jobRoleId`, `customFields:J`, `currentBillRate:J`, `currentCostRate:J`, `fields:J` (`customFields`, `jobRoleId`, `currentBillRate`, `currentCostRate`) |
| GET | `/users/{id}` | One user, needs `am*` scope. `/contacts` is enough for us |
| GET | `/groups` | `metadata:J`, `pageSize`, `pageToken`, `fields:J` (`metadata`). Needs `am*` scope |
| GET | `/groups/{id}` | `fields:J` (`metadata`) |

**fields** (contact reads): `metadata`, `customFields`, `jobRoleId`, `workScheduleId`, `currentBillRate`, `currentCostRate`.

**Current user:** `GET /contacts?me=true`. Use it as the token check. `me` is documented as "if present", so never send `me=false`.

**Contact**: `id`, `firstName`, `lastName`, `type` (`Person`, `Group`, `Asset`, `Robot`, `ServiceAccount`, `Workmate`), `profiles`, `avatarUrl`, `timezone`, `locale`, `deleted`, `me` (only on the current user), `memberIds` (groups only), `myTeam` (default group only), `title`, `companyName`, `phone`, `location`, `primaryEmail`, `jobRoleId`, `workScheduleId`, `metadata`, `customFields`, `currentBillRate`, `currentCostRate`.

**profiles[]**: `accountId*`, `email*`, `role*` (`User`, `Collaborator`), `external*`, `admin*`, `owner*`, `active*`. Archived group entries had no `email` [2019], so keep it optional.

**Group**: `id`, `accountId`, `title`, `memberIds`, `childIds`, `parentIds`, `avatarUrl`, `myTeam`, `metadata`.

- A group contact has its title in `firstName` and an empty `lastName` [2019].
- A group id "can be used in folder/task sharing requests only" [2019], so not as an assignee.
- Keep deleted users in the cache: old tasks and comments still refer to them. Whether `/contacts` without `deleted` returns them is UNVERIFIED (P25). Resolve missing ids with `/contacts/{ids}`.

## 13. Comments

Sources: `getcommentsempty`, `gettaskssinglecomments`, `getfolderssinglecomments`, `getcommentsmulti`, `getcommentssinglecomments`, `posttaskssinglecomments`, `postfolderssinglecomments`, `postcommentssinglecomments`, `putcommentssingle`, `deletecommentssingle`, `docs/special-syntax`.

| Method | Path | Parameters |
|---|---|---|
| GET | `/tasks/{id}/comments`, `/folders/{id}/comments` | `plainText` (false), `types:J`, `fields:J` (`type`) |
| GET | `/comments/{id},{id}` (max 1000) | same |
| GET | `/comments/{id}/comments` (replies) | `plainText`, `fields:J` |
| GET | `/comments` | `plainText`, `types:J`, `createdDate:J Range<Instant>` (**7 days or shorter**), `updatedDate:J` (deprecated), `limit` (1000), `fields:J` |
| POST | `/tasks/{id}/comments`, `/folders/{id}/comments`, `/comments/{id}/comments` | `text*`, `plainText` (false: text is HTML) |
| PUT | `/comments/{id}` | `text*`, `plainText`. **Only within 5 minutes after creation** |
| DELETE | `/comments/{id}` | |

**Comment**: `id`, `authorId`, `text`, `createdDate`, `updatedDate` (deprecated, holds the created date), `taskId` or `folderId` (exactly one), `rootCommentId` (replies), `type` (`Regular`, `Email`; optional field), and for email comments `direction` (`Incoming`, `Outgoing`), `emailSubject`, `externalRequester: {id*, email*, firstName*, lastName}`.

- `types` defaults to `[Regular]`. To show email comments, send `types=["Regular","Email"]`.
- The order of `/tasks/{id}/comments` is not documented. Sort by `createdDate` locally. Whether replies are included there is UNVERIFIED (P26).
- `/comments` without a date range covered the last 7 days in [2019].
- Edits are **not detectable**: `updatedDate` does not change on edit, and `/comments` filters by creation. Deletions leave no trace either. To refresh a visible task, re-read its whole comment list.
- The virtual root and recycle bin folders cannot have comments.
- When posting user-typed text, either send `plainText=true` or HTML-escape `& < >`. Mentions need HTML mode.

```json
{ "id": "IEAEXMPLIM000001", "authorId": "KUAEXMP1", "text": "Timber arrives <b>Monday</b>", "createdDate": "2026-02-10T09:15:00Z", "updatedDate": "2026-02-10T09:15:00Z", "taskId": "IEAEXMPLKQ000001" }
```

## 14. Attachments

Sources: `gettaskssingleattachments`, `getfolderssingleattachments`, `getattachmentsempty`, `getattachmentsmulti`, `getattachmentssingledownload`, `getattachmentssinglepreview`, `getattachmentssingleurl`, `posttaskssingleattachments`, `postfolderssingleattachments`, `putattachmentssingle`, `deleteattachmentssingle`, plus [2019] for upload.

| Method | Path | Parameters |
|---|---|---|
| GET | `/tasks/{id}/attachments`, `/folders/{id}/attachments` | `versions`, `createdDate:J Range<Instant>`, `withUrls` |
| GET | `/attachments` | same; `createdDate` **required**, under 31 days |
| GET | `/attachments/{id},{id}` (max 1000) | `versions` |
| GET | `/attachments/{id}/download[/name.ext]` | Bytes. The optional name is returned as the file name |
| GET | `/attachments/{id}/preview[/name.ext]` | `size`: `w44`, `w100` (default [2019]), `w200`, `w300`, `w400`, `h400`. Bytes |
| GET | `/attachments/{id}/url` | `[{url, playlistUrl?}]` |
| POST | `/tasks/{id}/attachments`, `/folders/{id}/attachments` | Raw body, or `url`, `type`, `externalId`, `whiteboardId` |
| PUT | `/attachments/{id}` | Raw body or `url`. Adds a new version |
| DELETE | `/attachments/{id}` | **Not recoverable** from the recycle bin [Postman] |

### Upload

Raw bytes as the body, no multipart. The headers are missing from the current docs and come from [2019]:

```http
POST /api/v4/tasks/IEAEXMPLKQ000001/attachments HTTP/1.1
Authorization: bearer <token>
Content-Type: application/octet-stream
X-Requested-With: XMLHttpRequest
X-File-Name: plan.pdf

<bytes>
```

- The response `contentType` was derived from the file name in the example (`text/plain` for `.txt`).
- UNVERIFIED (P27): encoding of non-ASCII names in `X-File-Name` (try percent-encoded UTF-8), maximum size, chunked transfer. Send `Content-Length`.
- `type` defaults to `Wrike`. With `url`, Wrike downloads the file. For `Whiteboard`, give exactly one of `whiteboardId`, `externalId`, `url`.

### Model

`id`, `authorId`, `name`, `createdDate`, `version`, `type`, `contentType`, `size` (-1 for external), `taskId` or `folderId` (one), `commentId`, `currentAttachmentId`, `originVersionId`, `previewUrl`, `url` (with `withUrls`), `playlistUrl`, `reviewIds`, `width`, `height`, `whiteboardId`.

`type`: `Wrike`, `Google`, `DropBox`, `Box`, `OneDrive`, `SharePoint`, `External`, `DAM`, `Whiteboard`. `Google` and `Box` can be opened only by URL; Wrike cannot download them [2019].

- **Versions.** PUT creates a new attachment with a **new id** and `version` + 1. Lists return only the current version unless `versions=true`; old ones then carry `currentAttachmentId` [2019]. Group by `currentAttachmentId ?? id`. `originVersionId` is the first version and is the id that approvals use.
- **URLs.** Links from `withUrls` and `/url` are valid for **24 hours** from the request. Never store them; store the id. They point to another host (`storage.www.wrike.com` in the archived example) and are public, so do not send the `Authorization` header there.
- If `/download` redirects, strip `Authorization` on a host change. Whether it redirects or supports `Range` is UNVERIFIED (P28).

## 15. Async jobs and batch

Sources: `getasync_jobsingle`, `postbatchempty`, `postfolder_blueprintssinglelaunch_async`.

`GET /async_job/{id}` returns `id`, `type` (`CopyFolder`, `BatchOperation`, `FolderBlueprintLaunch`, `TaskBlueprintLaunch`, `SubmitRequestForm`), `status` (`InQueue`, `InProgress`, `Completed`, `Failed`), `progressPercent`, `totalCount`, `processedCount`, `errorMessage`, `result`.

`result` is `{folderId}` for `CopyFolder`, `{operations}` for batches. For blueprint launches it is not documented. Poll every 1 s, backing off to 5 s; the polls count against the rate limit. How long a finished job stays readable is UNVERIFIED.

`POST /batch`: `operations*:J`, max 100 of `{type*: "TaskCreate" | "FolderCreate", input*: {folderId*, …same names as the single create call}, clientId?}`. It is asynchronous, not transactional, and limited by a per-account quota. Each operation result has `clientId` (matches the request), `type`, `status`, `value: {id}`, `errorCode`, `errorMessage`. The strings used in `status` and `errorCode` are not documented (P29).

## 16. HTML dialect

Source: `docs/special-syntax`.

| Where | Allowed |
|---|---|
| Descriptions (tasks, folders) | `<br>`, `<h1>`…`<h6>`, `<strong>`/`<b>`, `<em>`/`<i>`, `<u>`, `<s>`, `<span style="color:#hex">`, `<a href>`, `<img>`, `<ol>`, `<ul>`, `<li>`, `<table>`, `<tr>`, `<td>` |
| Comments | `<br>`, `<a href>`, mentions, `<blockquote …>`. An official example also uses `<b>` [Postman] |
| Text custom fields | `<strong>`, `<em>`, `<s>`, `<a href>`, `<code>`, `<pre>`, `<ol>`, `<ul>`, `<li>item\n</li>` (newline inside each item) |

- `span` color is a **highlight**. Only these colors are kept, others become the closest one: `#E1BEE7 #BBDEFB #C8E6C9 #FFCC80 #F8BBD0 #DBDBDB #FFFFFF #8E24AA #1E88E5 #43A047 #F57C00 #D81B60 #707070 #191919`.
- Links: `http`, `https`, `ftp`, `mailto` only. Add `rel="nofollow"` to links that leave Wrike.
- `<img>` may use only attachments of the task as source. The exact `src` form is not documented; the forms seen are in `docs/adr/2026-12-23-pictures-are-files-of-the-task.md`.
- Tables are plain N×M, no merged cells.
- `<p>`, `<div>`, `<code>` in descriptions, checklists and mentions in descriptions are not documented. The renderer must tolerate unknown tags by showing their text, and the editor must refuse to overwrite a description it cannot represent.
- The server may rewrite the HTML that it stores. After a save, keep the returned `description` as the new base.
- `descriptionFormat=Markdown` converts on read and on write. It is lossy by nature (highlights, tables); use it for display only.

Mentions and quotes in comments:

```html
<a class="stream-user-id avatar" rel="KUAEXMP1">@Alex Example</a>
<a class="stream-user-id avatar quasi-contact" rel="@followers">@followers</a>
<a class="stream-user-id avatar quasi-contact" rel="@assignees">@assignees</a>
<blockquote data-entrytype="comment" data-entryid="IEAEXMPLIM000001" data-user="KUAEXMP1" data-date="…">Quoted text</blockquote>
<blockquote data-entrytype="task" data-entryid="IEAEXMPLKQ000001" data-title="Order timber">Quoted text</blockquote>
```

`data-entrytype` is `comment`, `task` or `folder`. The timestamp format in `data-date` is not documented.

Treat all received HTML as untrusted. Parse it into widgets, never into a web view with scripts.

## 17. Colors

Sources: `getcolorsempty`, `getworkflowsempty`, `getcustomfieldsempty`, `getjobrolesempty`.

`GET /colors` returns `[{ "name": "Brown", "hex": "#795548" }]`. It takes no parameters. Fetch it once and cache it, with the tables below as the built-in fallback.

**Table A: statuses and dropdown options** (official)

| Name | Hex | Name | Hex |
|---|---|---|---|
| `Brown` | `#795548` | `DarkCyan` | `#009688` |
| `Red` | `#E91E63` | `Green` | `#8BC34A` |
| `Purple` | `#9C27B0` | `YellowGreen` | `#CDDC39` |
| `Indigo` | `#673AB7` | `Yellow` | `#FFEB3B` |
| `DarkBlue` | `#3F51B5` | `Orange` | `#FF9800` |
| `Blue` | `#2196F3` | `Gray` | `#9E9E9E` |
| `Turquoise` | `#00BCD4` | `DarkRed` | `#F44336` |

**Table B: folder colors.** The names are official, the hex values are not in the docs. UNVERIFIED (community: a `/colors` response recorded in 2020 in the open-source `nodkz/wrike-graphql`, `bonus/examples/2.md`; ten of the values also appear in the official highlight list). `None` and `Person` are valid names without a hex value.

| Name | 1 | 2 | 3 | 4 |
|---|---|---|---|---|
| `Purple` | `#E1BEE7` | `#CE93D8` | `#BA68C8` | `#8E24AA` |
| `Indigo` | `#D1C4E9` | `#B39DDB` | `#9575CD` | `#5E35B1` |
| `DarkBlue` | `#C5CAE9` | `#9FA8DA` | `#7986CB` | `#3949AB` |
| `Blue` | `#BBDEFB` | `#90CAF9` | `#64B5F6` | `#1E88E5` |
| `Turquoise` | `#B2EBF2` | `#80DEEA` | `#4DD0E1` | `#00ACC1` |
| `DarkCyan` | `#B2DFDB` | `#80CBC4` | `#4DB6AC` | `#00897B` |
| `Green` | `#C8E6C9` | `#A5D6A7` | `#81C784` | `#43A047` |
| `YellowGreen` | `#E6EE9C` | `#DCE775` | `#C0CA33` | `#AFB42B` |
| `Yellow` | `#FFF59D` | `#FFEE58` | `#FBC02D` | `#F9A825` |
| `Orange` | `#FFCC80` | `#FFB74D` | `#FF9800` | `#F57C00` |
| `Red` | `#FFCDD2` | `#EF9A9A` | `#E57373` | `#E53935` |
| `Pink` | `#F8BBD0` | `#F48FB1` | `#F06292` | `#D81B60` |
| `Gray` | `#B0BEC5` | `#546E7A` | `#2D3E4F` | none |

Folder color names join family and number: `Purple1`, `DarkCyan4`. The job role avatar palette uses the same names for **different** colors (avatar `Purple1` is `#BA68C8`, folder `Purple1` is `#E1BEE7`). Do not share one map.

## 18. Remaining endpoints

### Account

Source: `getaccountempty`. `GET /account`: `metadata:J`, `fields:J` (`metadata`, `customFields`, `subscription`).

**Account**: `id`, `name`, `dateFormat` (`dd/MM/yyyy`, `MM/dd/yyyy`), `firstDayOfWeek` (`Sat`, `Sun`, `Mon`), `workDays` (`Mon`…`Sun`), `rootFolderId`, `recycleBinId`, `createdDate`, `joinedDate`, `subscription: {type, paid, suspended, userLimit}`, `metadata`, `customFields`.

Load this first: other calls need `rootFolderId` and `recycleBinId`. A token sees exactly one account. The contents of the root depend on what is shared with the user [2019].

### Recycle bin

Sources: `getfoldersempty`, `getfolderssinglefolders`, `getaccountempty`, `puttaskssingle`, `putfolderssingle`, [2019].

- Deleted folders: `GET /folders?deleted=true`, or `GET /folders/{recycleBinId}/folders`.
- Deleted tasks: `GET /folders/{recycleBinId}/tasks`. [2019] says the id "can be used in queries to get all folders/tasks in the Recycle Bin" and cannot be used in modification queries. This project has seen both `?deleted=true` and the tasks query work live. Send `descendants=true&subTasks=true&pageSize=1000`. Which of the two are needed for full coverage is UNVERIFIED (P19).
- `updatedDate` works as a filter on both, which allows an incremental deletion feed. That deletion moves `updatedDate` is shown in the archived examples [2019]; for the descendants of a deleted folder it is UNVERIFIED (P19).
- Items have scope `RbTask`, `RbFolder`; the virtual root has `RbRoot`.
- By-id reads of binned items succeed and show the `Rb*` scope. UNVERIFIED (observed).
- Restore: `PUT /tasks/{id}` or `PUT /folders/{id}` with `restore=true`. A task returns to its folder without its dependencies (section 22). A folder returns to its parent, with tasks that were deleted before it (section 24). For subtasks it is UNVERIFIED (P19).
- No endpoint erases an item for good, and the retention time is not in the API docs.

### Approvals

Sources: `getapprovalsempty`, `gettaskssingleapprovals`, `getfolderssingleapprovals`, `getapprovalsmulti`, `posttaskssingleapprovals`, `putapprovalssingle`, `deleteapprovalssingle`.

| Method | Path | Parameters |
|---|---|---|
| GET | `/approvals` | `statuses`, `updatedDate:J Range<Instant>`, `approvers:J`, `pendingApprovers:J`, `type`, `dueDate:J Range<LocalDate>`, `limit`, `pageSize`, `nextPageToken` |
| GET | `/tasks/{id}/approvals`, `/folders/{id}/approvals` | |
| GET | `/approvals/{id},{id}` (max 1000) | |
| POST | `/tasks/{id}/approvals`, `/folders/{id}/approvals` | `description`, `dueDate`, `approvers:J`, `attachments:J` (origin version ids), `autoFinishOnApprove` (true), `autoFinishOnReject` (true), `finalDecisionStrategy` |
| PUT | `/approvals/{id}` | `description`, `dueDate`, `addApprovers:J`, `removeApprovers:J`, `addAttachments:J`, `removeAttachments:J`, `autoFinishOnApprove`, `autoFinishOnReject`, `finalDecisionStrategy` |
| DELETE | `/approvals/{id}` | Cancels it; the result has `status: "Cancelled"` |

**Approval**: `id`, `taskId` or `folderId`, `authorId`, `title`, `description`, `type` (`Regular`, `FilesOnly`), `status` (`Draft`, `Pending`, `Approved`, `Rejected`, `Cancelled`, `NotRequired`), `dueDate`, `updatedDate`, `decisions: [{approverId, status: Pending|Approved|Rejected|NotRequired, comment, updatedDate}]`, `attachmentIds`, `finished`, `finisherId`, `autoFinishOnApprove`, `autoFinishOnReject`, `finalDecisionStrategy` (`FirstDecisionWins`, `WaitAllWithVeto`), `taskGroupStatusChange: {taskId, approvalStatus, taskStageAfterApproval}`.

- **REST has no documented way to approve or reject.** Offer "open in Wrike" for decisions.
- Without approvers the approval is created as `Draft`, otherwise `Pending`.
- `statuses` is a scalar in the OpenAPI spec but a JSON array in the archived example (`["Pending"]`). Send an array (P31).
- Approvals created through the API do not trigger workflow automation.
- "Waiting for me": `pendingApprovers=["<my id>"]&statuses=["Pending"]`.

### Timelogs

Sources: `gettimelogsempty`, `gettaskssingletimelogs`, `getfolderssingletimelogs`, `getcontactssingletimelogs`, `gettimelog_categoriessingletimelogs`, `gettimelogsmulti`, `posttaskssingletimelogs`, `puttimelogssingle`, `deletetimelogssingle`, `gettimelog_categoriesempty`.

| Method | Path | Parameters |
|---|---|---|
| GET | `/timelogs`, `/tasks/{id}/timelogs`, `/folders/{id}/timelogs`, `/contacts/{id}/timelogs`, `/timelog_categories/{id}/timelogs` | `createdDate:J`, `updatedDate:J` (`Range<Instant>`), `trackedDate:J Range<LocalDateTime>`, `me`, `descendants` (true), `plainText`, `timelogCategories:J` (max 1000), `exportStatuses:J`, `billingTypes:J`, `approvalStatuses:J`, `limit`, `pageSize`, `nextPageToken`, `fields:J` |
| GET | `/timelogs/{id},{id}` (max 1000) | `plainText`, `fields:J` |
| POST | `/tasks/{id}/timelogs` | `comment*`, `hours*`, `trackedDate*`, `plainText`, `categoryId`, `onBehalfOf`, `fields:J` (`approvalStatus`, `billingType`) |
| PUT | `/timelogs/{id}` | `comment`, `hours`, `trackedDate`, `plainText`, `categoryId`, `fields:J` as POST |
| DELETE | `/timelogs/{id}` | |
| GET | `/timelog_categories` | `[{id, name, order, hidden}]` |

**fields** (GET): `approvalStatus`, `lockStatus`, `exportStatus`, `billingType`; the scoped and by-id forms also have `finance`.

**Timelog**: `id`, `taskId`, `userId`, `categoryId`, `hours` (float, 0 to 24), `trackedDate` (local date), `comment`, `createdDate`, `updatedDate`, `billingType`, `approvalStatus` (`NotSubmitted`, `Pending`, `Approved`, `Rejected`), `lockStatus` (`Locked`, `Unlocked`), `exportStatus` (`NotExported`, `ReadyForExport`, `Exported`), `finance: {actualCost, actualFees, currency}`.

- `comment` is required on create; whether an empty string is accepted is UNVERIFIED (P32).
- `me`, like on contacts, is "if present". Leave it out instead of sending `false`.
- Time can be logged on tasks only, not on folders or projects. Do not offer editing when `lockStatus` is `Locked`.

### Work schedules and exclusions

Sources: `getworkschedulesempty`, `getworkschedulessingle`, `postworkschedulesempty`, `putworkschedulessingle`, `getworkschedulessingleworkschedule_exclusions`, `postworkschedulessingleworkschedule_exclusions`, `getuser_schedule_exclusionsempty`, `postuser_schedule_exclusionsempty`, `getworkschedulessingleworkschedule_capacity_change`, `getuser_schedule_partial_exclusionempty`.

All need `amReadOnlyWorkSchedule` or `amReadWriteWorkSchedule`. The Gantt chart must work without them: fall back to account `workDays` and 480 minutes per day.

| Method | Path | Parameters |
|---|---|---|
| GET | `/workschedules`, `/workschedules/{id}` | `fields:J` (`userIds`) |
| POST | `/workschedules` | `title*`, `workweek*:J` (max 7), `addUsers:J`, `capacityMinutes`, `fields:J` |
| PUT | `/workschedules/{id}` | `title`, `workweek:J`, `addUsers:J`, `removeUsers:J`, `capacityMinutes`, `fields:J` |
| DELETE | `/workschedules/{id}` | |
| POST | `/workschedules/{id}/duplicate` | `title*` |
| GET | `/workschedules/{id}/workschedule_exclusions` | `dateRange:J Range<LocalDate>` |
| POST | `/workschedules/{id}/workschedule_exclusions` | `fromDate*`, `toDate*`, `exclusionType*` |
| GET, PUT, DELETE | `/workschedule_exclusions/{id}` | PUT: `fromDate`, `toDate`, `exclusionType` |
| GET | `/user_schedule_exclusions` | `dateRange:J`, `userIds:J` |
| POST | `/user_schedule_exclusions` | `userId*`, `fromDate*`, `toDate*`, `exclusionType*` |
| GET, PUT, DELETE | `/user_schedule_exclusions/{id}` | PUT as above |
| GET | `/workschedules/{id}/workschedule_capacity_change` | `dateRange:J` |
| GET | `/user_schedule_partial_exclusion`, `/user_schedule_capacity_change` | `userIds*`, `dateRange*` |

- **WorkSchedule**: `id`, `title`, `scheduleType` (`Default`, `Custom`), `workweek: [{workDays: WeekDay[], capacityMinutes?}]`, `userIds`.
- Writing uses another shape: `workweek=[{"dayOfWeek":"Mon","isWorkDay":true}, …]`.
- **Schedule exclusion**: `id`, `fromDate`, `toDate`, `isWorkDays`, `exclusionType` (`PublicHolidays`, `OtherEvent`, `AdditionalWorkDays`).
- **User exclusion**: the same plus `userId`; types `VacationPTO`, `Overtime`, `OtherNonWorking`.
- `isWorkDays: true` means the exception **adds** working days (`AdditionalWorkDays`, `Overtime`).
- Users without an explicit custom schedule use the `Default` one.
- That `toDate` is inclusive is UNVERIFIED (P33). Schedules carry capacity but no working hours.

### Request forms

Sources: `getrequest_formsempty`, `getspacessinglerequest_forms`, `getrequest_formssingle`, `postrequest_formssinglesubmit`, `postrequest_formssingleprefill_url`.

| Method | Path | Parameters |
|---|---|---|
| GET | `/request_forms`, `/spaces/{id}/request_forms` | `plainTextDescription`, `limit`, `pageSize` (max 100), `nextPageToken`, `fields:J` (`dataUsageStatistics`) |
| GET | `/request_forms/{id}` | `plainTextDescription`, `fields:J` |
| POST | `/request_forms/{id}/submit` | `formFields*:J` = `[{fieldId*, values*: string[]}]`. Returns `{formId, taskId?, projectId?}` |
| POST | `/request_forms/{id}/prefill_url` | `formFields*:J`. Returns `{url}` |

**RequestForm**: `id`, `title`, `description` (text with `<br>`), `spaceId`, `pages: [{id, title, fields}]`.

**Field**: `id*`, `title*`, `type*` (`TextField`, `TextArea`, `Number`, `Name`, `Email`, `Date`, `ComboBox`, `CheckBox`, `User`, `Importance`, `Attachment`, `Separator`), `mandatory*`, `helperText`, `prompt`, `lineCount`, `dateFormat`, `items: [{id*, title*, selectedByDefault}]`, `limit: {type*, from, to, days}` with type `UNLIMITED`, `FUTURE_DATE_ONLY`, `DATE_BEFORE`, `DATE_AFTER`, `DATE_BETWEEN`, `X_DAYS_AFTER_TODAY`.

Not documented: branching between pages, whether `values` for choices are item ids or titles, date format, attachments on submit (P34). First version: list the forms and open `prefill_url` in the browser.

### Blueprints

Sources: `getfolder_blueprintsempty`, `getspacessinglefolder_blueprints`, `postfolder_blueprintssinglelaunch_async`, `gettask_blueprintsempty`, `getspacessingletask_blueprints`, `posttask_blueprintssinglelaunch_async`.

| Method | Path | Parameters |
|---|---|---|
| GET | `/folder_blueprints` | `permalink`, `title`, `customFields:J` (filters, max 25), `fields:J` (`customFields`) |
| GET | `/spaces/{id}/folder_blueprints` | `permalink`, `fields:J` |
| GET | `/task_blueprints` | `permalink`, `title`, `limit` (1000), `pageSize`, `nextPageToken`, `customFields:J`, `fields:J` |
| GET | `/spaces/{id}/task_blueprints` | `permalink`, `limit`, `pageSize`, `nextPageToken`, `fields:J` |
| POST | `/folder_blueprints/{id}/launch_async` | `parent*`, `title*`, options below |
| POST | `/task_blueprints/{id}/launch_async` | `title*`, exactly one of `parentId`, `superTaskId`, options below |

Options: `titlePrefix`, `copyDescriptions` (true), `notifyResponsibles` (**true**), `copyResponsibles` (true), `copyCustomFields` (true), `copyAttachments` (false), `rescheduleDate`, `rescheduleMode`, `entryLimit`. Both launches return an async job.

**Blueprint**: `id`, `title`, `childIds`, `scope` (`BpRoot`, `FolderBp`, `TaskBp`), `permalink`, `customFields`. Space blueprints appear to need the space endpoints, as "account-level" is stated for the others.

## 19. Traps

**Dates**
1. Updating `duration` without `start` and `due` clears the dates. Always send the whole `dates` object.
2. `due` alone turns the task into a milestone. `start` alone is not allowed.
3. Task dates have no zone. Converting them shifts days.
4. `duration` is working minutes, 480 per day, and depends on the schedule. Do not compute an end date by adding minutes to a start.

**Reading**
5. Task lists leave out `description`, `parentIds`, `responsibleIds`, `customFields` and more unless requested; by-id reads return them. A missing key means "not requested", not "empty". Never overwrite a cached value because a key is absent.
6. The `fields` lists differ between the list and by-id forms, and between the account, folder and space forms (`finance`).
7. `fields` must be repeated on every page.
8. Any folder filter silently switches from `folderTree` to `folders`, with different items.
9. `subTasks` and `descendants` must be sent explicitly.
10. An id list fails as a whole if one id is erased or invalid. UNVERIFIED (observed by the prototype; status code not recorded). Split the list in halves until the bad id is isolated.
11. By-id responses are not in request order.
12. Deleted items leave folder queries without a trace. Use the recycle bin, and treat "missing" only as a hint.
13. Losing access looks like deletion.
14. `/workflows` and `/custom_item_types` leave out space-level entries.
15. Offset paging can skip rows while data changes.
16. Lists can be large in one response: `/folders` has no paging in tree mode, `/timelogs` returns everything without `pageSize`.

**Comments and attachments**
17. The `updatedDate` filter and field on comments are deprecated. They hold the created date.
18. The account comment query spans at most 7 days, the account attachment query less than 31.
19. Comments can be edited for only 5 minutes.
20. A new attachment version has a new id.
21. Attachment URLs expire after 24 hours and must be fetched without our token.
22. Deleting an attachment is final.

**Writing**
23. Custom field values are strings. Multi-select is a JSON array inside a string.
24. Project owners: `ownerIds` on create, `ownersAdd`/`ownersRemove` on update.
25. Bulk task update cannot change title, dates or importance.
26. The folder delete keeps descendants that have another parent.
27. `notifyResponsibles` is true by default when launching a blueprint: it sends notifications to real people. So do mentions and probably assignments.
28. A dependency write needs rights on both ends, and the task types must fit the relation.
29. Retrying a timed-out POST can duplicate.
30. Descriptions have no documented size limit. Put them in the form body, never in the URL, and leave `description` out of large list syncs; use `briefDescription` there and load the full text by id.
31. Metadata belongs to the API application. Another token's app cannot see our entries.

**Protocol**
32. A wrong host gives 401, not 404 or a redirect.
33. `expires_in` is a string.
34. `/groups` pages with `pageToken`, everything else with `nextPageToken`.
35. Parameters described as "if present" (`me`) must be left out, not set to `false`.
36. The OpenAPI pages contain errors: the reduced `Folder` schema, both dependency ids "required", `withInvitations` "required" on folder update, and boolean defaults given as strings. Do not generate code from them.

### Fake server: minimum behavior

- Accept parameters from query or form body; reject unknown `fields` values with 400 `invalid_parameter`, so that tests catch trap 6.
- Return optional fields only when asked, per endpoint. Return `kind`, `data`, and `nextPageToken`/`responseSize` on paged lists.
- Implement tokens as live offsets, with expiry for folder tokens.
- Use whole-second timestamps; move `updatedDate` on every write except comments.
- Implement tree and folders mode, multi-parent delete, recycle bin and restore.
- Clear dates when `duration` comes alone; make milestones from `due` alone; fill `09:00` and `17:00`.
- Fail a whole id list on one erased id; return by-id results in shuffled order.
- Reject comment edits after 5 minutes; give new attachment versions new ids.
- Allow injected 401, 403, 429 (with and without `Retry-After`), 500, timeouts after the write was applied, and slow responses.
- Make every UNVERIFIED behavior a switch, so the probe results can be applied in one place.

## 20. Unknown, needs a live probe

Run these only in a private sandbox folder, with throwaway items, no assignees other than the token's owner and no mentions. Record status, headers, body shape and timing, with ids and names removed.

| # | Question | Experiment |
|---|---|---|
| P1 | Body encodings | Create a task with a form body, then with `Content-Type: application/json`. Send a title with a space as `+` and as `%20`, plus emoji and `&` |
| P2 | Rate-limit behavior | Send `GET /version` at 5, 7, 10 and 20 per second for 20 s each. Note the first 429, its `error` and all headers |
| P3 | Range ends | Take a task's `updatedDate` T. Query with `start=T,end=T+1s` and `start=T-1s,end=T` |
| P4 | Zone of dates | Set a due date, change the user's zone in Wrike, read again. Query `dueDate` with a time just inside and outside |
| P5 | Default hours and duration | Create Planned tasks with dates only: Mon to Wed; Fri to Mon with and without `workOnWeekends`; across a schedule exception. Also with a time of 13:00. Read `dates` |
| P6 | Conflicting dates | Send `start`, `due` and a `duration` that does not match. Then `duration` alone, `due` alone and `start` alone on a Planned task |
| P7 | Paging | `/tasks` without `pageSize` on more than 1000 tasks: is there a token? Reuse a token after 5, 61 and 180 minutes. Send a token without `fields`, and with a changed filter. Is `responseSize` on every page? |
| P8 | Id list size | GET 100, 200, 500 and 1000 ids. Note any 414 or 400. Then include one malformed, one foreign and one erased id: which code, and does it name the id? |
| P9 | Full folder listing | Compare the id set of `/folders` with `/folders?descendants=true&updatedDate={"start":"2000-01-01T00:00:00Z"}`. Does `pageSize` alone switch the mode? Do `fields` work in tree mode? |
| P10 | Strictness of `fields` | By-id reads with `fields=["description"]`, `["parentIds"]` and `["nonsense"]` |
| P11 | Folder color | Read a colored folder in tree mode, in folders mode, by id, and by id with `fields=["color"]`. Fetch `/colors` and compare with table B |
| P12 | Empty project | Create with `project={}` and with only `title` in a second call |
| P13 | `withInvitations` | Update a folder title without it |
| P14 | Unfollow | `follow=false` on a followed task |
| P15 | Status rules | Set a `customStatus` from another workflow. Set `status=Completed` and see which status results. Send both. Set a hidden status |
| P16 | Bulk failure | Bulk update two tasks, one of them deleted. Was the other changed? |
| P17 | Last parent | `removeParents` with a task's only folder, with and without a super task |
| P18 | Order | Create A, B, C. Move C with `priorityBefore=A`, then `priorityAfter=A`. Read all three `priority` values each time. Repeat 60 times between the same two tasks and watch for renumbering. Compare with the order in the web app. Repeat for a task in two folders |
| P19 | Recycle bin | Folder with a subfolder, a task, a subtask and a dependency. Delete the folder. Query the bin with every combination of `descendants` and `subTasks`. Compare `updatedDate` before and after for every item. Restore each and compare parents, super tasks and dependencies. Delete an item that is already in the bin |
| P20 | Permanent-token scopes | `GET` `/workschedules`, `/groups`, `/users/{me}`, `/access_roles` |
| P21 | OAuth refresh host | Refresh at `login.wrike.com` and at the account's `host` |
| P22 | Dependency cascade | A → B FinishToStart with lag. Move A past B. Read B at 0, 1, 5 and 15 s. Does B's `updatedDate` move? Repeat with `lagTime` changed and with a completed B |
| P23 | Space custom fields | Compare `/customfields` with `/spaces/{id}/customfields` |
| P24 | Custom field encodings | One field of every type. Set each in the web app, read by API, write the same string back, read again. Date with and without time; 12.5 %; 1 h 30 m; 1234.56 in a currency; two people; checkbox off versus never set; an option not in the list; wrong-type text. Rename an option and read again |
| P25 | Deleted contacts | `/contacts` with no `deleted`, `true` and `false`; by id for a deleted user |
| P26 | Comment lists | Task with 3 comments, 2 replies and one edit. Compare the task list, the replies list and by-id reads. Is `rootCommentId` present? Does the edit change anything? Does a comment move the task's `updatedDate`? |
| P27 | Upload | Names with spaces, accents, emoji and quotes, raw and percent-encoded. Files of 0 bytes, 1 MB and 100 MB. Without `X-Requested-With` |
| P28 | Download | Follow `/download` manually: status, `Location`, `Content-Type`, `Content-Disposition`, `ETag`, `Range` support. Preview for PDF, image and an unsupported type |
| P29 | Batch result | Batch of two creates, one invalid. Record the finished `async_job` body. Read it again after 1 h |
| P30 | HTML round trip | Write a description with every allowed tag plus `<p>`, `<div>`, `<code>`, `<hr>`, a checklist made in the web app, an image and a mention. Compare what comes back as HTML and as Markdown. Then 64 KB, 256 KB and 1 MB of text |
| P31 | Approval filter | `statuses=Pending`, `statuses=["Pending"]`, `statuses=["Pending","Draft"]` |
| P32 | Timelog | Create with `comment=` empty, `hours=0`, `hours=24.5`, and two decimals |
| P33 | Exclusion ends | One-day exception with equal dates; task duration across it |
| P34 | Request form | Own test form with every field type. Submit choices as ids, then as titles |
| P35 | Write visibility | After each PUT, how soon do by-id and list reads and the `updatedDate` filter show it? This sets the delta overlap |
| P36 | Concurrent edits | Two PUTs to different fields of one task at once: are both kept? Two folder writes in parallel: any error? |

## 21. Probed live (read-only, 2026-12-21)

These results override UNVERIFIED claims above.

| Question | Result |
|---|---|
| P3 range bounds | `updatedDate.start` is inclusive, `end` is exclusive |
| Ascending `sortField=UpdatedDate` with `descendants` and `subTasks` | Honored |
| P8 ids per path | 500 task ids work. 1000 fail with a non-JSON `400 Bad request` HTML page (URL too long). Use at most 400 |
| One malformed id in a list | Whole request fails: `400 invalid_request`, "Invalid Task ID" |
| P9 full folder walk | `updatedDate={"start":"2000-01-01T00:00:00Z"}` returns every folder in full model, recycle bin included (`RbFolder`) |
| Account-wide `/tasks?updatedDate` | Returns changes from all spaces, subtasks included, in one walk. It can replace per-root deltas |
| P23 `/customfields` | Includes space-level fields |
| Space workflows | `/workflows` alone leaves many task statuses unresolved. Load `/spaces/{id}/workflows` for each space too; some statuses may still be unknown and need a neutral fallback |
| P24 `Numeric` | Plain decimal text; empty string occurs and means unset |
| P24 `Date` | `yyyy-MM-dd` |
| P24 `Duration` | `HH:MM` text, hours can exceed 99 (`"528:00"`) |
| P24 `CalculatedNumeric` | May be `HH:MM` when derived from durations. Show as text |
| P24 `DropDown` | Exact option text; a stored value can be missing from the options |
| Rate headers | None returned on success |
| `Contact` for `me=true` | Has `timezone`, `locale`, `primaryEmail` |
| `priority` | Fixed-length hex text; compare as plain strings |
| Folder list rows | Include `createdDate`, `updatedDate`, `parentIds`, `workflowId`, `permalink`, `sharedIds` |
| Description tags seen | `br li ul ol a label input b strong i em s span p h2 h3 table tr td img` (`label`+`input` are checklists) |
| Comment tags seen | `a` (mentions and links) |

## 22. Probed live with writes (2026-12-21)

Two throwaway tasks in a private space were created, linked, moved and deleted. Like section 21, these
results override UNVERIFIED claims above. Each was seen once, on one account.

| Question | Result |
|---|---|
| Time per write | Create, change, link and delete each took 0.3 to 0.4 s |
| Finding a new task by `metadata` | Works at once, so an uncertain create can be checked before it is sent again |
| New task in the account-wide delta | Present at once |
| Creating a dependency | Does **not** change `updatedDate` of either task. The task delta cannot see link changes made elsewhere |
| Moving a predecessor later through the API | Wrike moves the dependent task too, before the next read. It keeps its duration and skips the weekend |
| `updatedDate` of a task moved that way | Changes, so the delta reports it |
| Moving the predecessor back | The dependent task also went back to its earlier dates |
| Answer to `PUT /tasks/{id}` | Holds only the edited task, never the dependents that moved |
| Dates sent without a time | Become 09:00 and 17:00 on the default schedule; two days are 960 minutes |
| Deleting a task | Answer has scope `RbTask`, and `updatedDate` changes |
| Deleted task in the deltas | Gone from the account-wide delta. Present at once in `/folders/{RbRoot}/tasks?descendants=true&updatedDate=…` |
| Deleted task by id | Still readable, with scope `RbTask` |

Not tested: deleting a link, and whether that changes `updatedDate`.

## 23. Probed live with our own client (read-only, 2026-12-21)

The `api` client and the `store` took in a real account of about 7,400 tasks and 500 folders. No answer
failed to parse, no row had an unknown status, and `Store::verify` found no differences.

| Question | Result |
|---|---|
| Whole account, account-wide task list | 8 pages of 1000 with all list fields except descriptions, 0.3 to 0.6 s each, descending by `updatedDate` |
| Everything needed to work (reference data, folders, tasks, links) | 26 requests, 7.4 s, one after another |
| Tasks in no space | 31 %. They are in folders at the account's top level, or directly in its root folder (`rootFolderId`), which is then in their `parentIds`. Old accounts have such folders, and a folder can be shared without its space |
| `/folders/{rootFolderId}/tasks?descendants=true` | Every task of the account exactly once, in and out of spaces, 1,000 per page. 5.7 s for 7,441 tasks |
| An id that Wrike cannot decode: `/tasks/{id}`, `/folders/{id}`, `/dependencies/{id}`, `/comments/{id}`, `/tasks/{id}/comments` | `400` with `"error":"invalid_request"` and `"errorDescription":"Invalid Task ID"` (or Folder, Dependency, Comment). One such id in a batch refuses the whole batch the same way, so the engine splits a refused batch until the bad id is alone |
| P28 `/attachments/{id}/download` and `/preview` | Answer 200 directly with `Content-Length`. No redirect. `/url` points to another host under `wrike.com` |

Description markup, by how often it occurs: `br` (used far more than `p`), `li`, `label`, `input`, `b`, `ul`, `a`,
`span`, `h6`, `p`, `i`, `h2`, `s`, `u`, `h3`, `h1`, `td`, `ol`, `strong`, `table`. No line breaks in the source.

- Checklist: `<ul class="checklist" style="list-style-type: none;"><li><label><input type="checkbox" />Text</label></li></ul>`.
  A checked item has `checked="checked"`. The same list can also be written with the style but without the class.
- Styles seen: `list-style-type` on lists and items, `padding-left` on `p` (indentation), `color` and
  `background-color` on `span`.
- Punctuation is escaped with numbers: `&#34; &#61; &#39; &#96; &#43; &#64;`, plus `&amp; &lt; &gt;`.
- `code` blocks written with backticks are plain text (`&#96;`).
- Comments: mentions `<a class="stream-user-id avatar" rel="…">&#64;Name</a>`, also with the extra class
  `highlighted`; `br`; `pre`.

## 22. Probed live (writes, 2026-12-22)

One run of the real engine with six throwaway tasks in an empty space that only the owner sees.

| Question | Result |
|---|---|
| P22 linked tasks | Three tasks in a row, FinishToStart. A move of the first shifts the others by as many working days, forward and backward, and over weekends |
| P22 timing | All three have the same `updatedDate`, to the second. Longer chains were not tried |
| Answer to a write | A `POST` or `PUT` on a task returns it in full, with `description`, `dates`, `parentIds` and `dependencyIds` |
| Time per write | 250 to 410 ms |
| P19 deleted task | `DELETE` returns it with `scope: "RbTask"`, the recycle bin as its parent and without `dependencyIds`. `updatedDate` moves |
| P19 restored task | `restore=true` brings it back to its folder. **Its dependencies do not return** |
| P30 description | `<h2>`, `<b>`, `<i>`, `<br />`, `<ul>`, `<li>` and `&amp;` come back exactly as sent |
| P27 file names | Spaces and accents, percent-encoded, come back right |
| `metadata` on a new task | Finds the task again after a lost answer |
| Folder with `superTasks` | A new task with both is in the folder and below its parent |

## 24. Probed live with folders (writes, 2026-12-22)

One run of the real engine with a folder, a subfolder and two tasks in an empty space that only the owner
sees. The answer to the creation of the subfolder was thrown away on purpose.

| Question | Result |
|---|---|
| `metadata` on a new folder | Comes back in `GET /folders?updatedDate=…&fields=["metadata"]` and in `GET /folders/{id}`. Every folder has the field there, also those without any entry. The folder was found again after the lost answer |
| Answers to `POST`, `PUT` and `DELETE` | The folder in full, with `scope`, `parentIds`, `childIds`, `metadata` and `updatedDate`. After `DELETE`, the scope is `RbFolder` and the parent is the recycle bin |
| How soon a change shows | At once, in the list, by id and in the `childIds` of the parent |
| What moves `updatedDate` | Rename, delete and restore. **Not** a new task or folder in it, nor a task that leaves |
| `/folders/{id}/tasks` on an empty folder | An empty list |
| P13 `withInvitations` | Not needed, neither for `title` nor for `restore` |
| P19 restored folder | Returns to its parent. **A task that was in it comes back as well, also if it was deleted on its own before the folder** |
| Commas in the name of a folder | Wrike keeps a space in place of each. No folder of the account had a slash, a backslash or a double quote in its name either, while many tasks did |
| Time per write | 350 to 600 ms |

Not tried: two folder writes at once, a parent that is gone, folders that are hidden from the user, and
deleting what is deleted already.
