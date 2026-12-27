# Security

The threat model: every trust boundary the area files keep as rules --
access, the HTTP server, the router, tenants, the file format's readers,
the native library and the sync, the JS client, the studio, the desktop
app, the release tooling -- ordered in one place. For each, what it
protects, who attacks it and with what, the code that enforces it, the
test that proves it and what is deliberately not defended. It holds no
invariant of its own: each boundary's rule stays in the CLAUDE.md of the
area whose code enforces it, its long form in the design file its section
links, and a change to a boundary changes those first and this table in
the same pull request. [SECURITY.md](../../SECURITY.md) is the policy a
reporter and an operator act on; this is the map behind it, and the scope
an outside review would take ([For a reviewer](#for-a-reviewer)).

**How it is held.** `tools/security_md_check.py`, in CI's fmt job beside
SECURITY.md's own check, reads the [table](#the-boundaries) row by row:
each enforcing item, written `path::item`, must be defined at that path
outside its test module; each cited test, `path::test`, must be a test
there that CI builds and runs (a Rust `#[test]` not `#[ignore]`d, in a
file its crate's `tests/all.rs` or Cargo.toml names; a JS `test(` by its
title; a Python or shell test by its name); a row cites a test or says "no
test", never neither; there are 15 rows at the least; and every path,
link, anchor and flag of this file resolves. A Rust item or test is found
in code alone, where Rust's grammar puts an item: its comments, strings
and characters blanked by `tools/secret_eq_check.py`'s reader, every item
a `#[cfg(test)]` is on left out, so a name surviving in a comment, a
string or a type (`&'static T`, `*const T`) once its item is renamed or
deleted holds the row up no longer. A function renamed or a test deleted
fails the check, naming the row.

What the check proves is that each name exists where the row cites it,
and no more: not that the test exercises the boundary, nor that it would
fail with the enforcement taken away. That is the claim each row makes,
and the reviewers' to judge. It was read, not run -- each test's deciding
assertion against the item it stands for -- and a reviewer's first check
is to try some; the tests the internal review's fixes added (#677, #678,
#679) were each run against the code before their fix, and failed there.

**How a row reads.** *Enforced by* names the items that decide, not every
item on the path. *Proved by* names the tests whose assertions fail
without them. "No test" says what no test proves, a whole row's
enforcement or a part of it: each is a finding still open, which the check
names on every run, never hidden by citing a test nearby.

## The attackers

Each boundary's attacker is one of these, by what it holds:

- **A network peer** holding nothing: it can open connections, send any
  bytes, hold a connection open and read slowly.
- **A scoped caller**: a holder of a JSON Web Token the server's keys
  signed, its policy's rules what it may do.
- **Another tenant**: a tenant's own admin, its token or its webhook
  sender, against another tenant of the same node or router.
- **A page**: a web page in a victim's browser, against a server on the
  victim's machine or network -- a cross-site request, or a DNS name
  rebound to 127.0.0.1.
- **A webhook's sender**, or whoever captured an event and sends it again.
- **A peer of replication**: a primary a replica follows, a replica or an
  archiver a primary serves, or whoever stands in for one on a plain
  `http://` path.
- **Whoever hands the process bytes to open**: a `.fennec` file, an image,
  an archive, a backup, a sealed file, a SQLite file.
- **A PostgreSQL server** `fennec import` or a follower dials, or whoever
  stands in for it.
- **A registry or mirror** between a release and its installer, or a step
  of the build itself.
- **A co-tenant on the host**: another local user of the machine, or a
  second process.
- **The embedding app or page**: what calls the native library or the
  browser module, against the library's memory.

## The boundaries

Paths are the repository's; `a.rs::T::f` is the method `f` of `T` in
`a.rs`. Each boundary's section follows the [list of what is not
defended](#not-defended).

| # | Boundary | Attacker | Enforced by | Proved by |
|---|---|---|---|---|
| 1 | [Scoped tokens](#scoped-tokens) | a scoped caller | `crates/fennec-http/src/lib.rs::scoped`, `crates/fennec-http/src/access.rs::Scope::rewrite_with`, `crates/fennec-http/src/access.rs::and`, `crates/fennec-http/src/access.rs::Check::before_upsert`, `crates/fennec-http/src/access.rs::rule`, `crates/fennec-http/src/access.rs::one_collection`, `crates/fennec-http/src/access.rs::kind_held` | `crates/fennec-http/tests/rules_first.rs::a_failing_term_over_a_row_the_rules_hide_answers_as_no_row`, `crates/fennec-http/tests/rules_first.rs::an_upserts_else_set_reads_no_row_the_token_may_not_update`, `crates/fennec-http/tests/rules_first.rs::a_scoped_explain_is_refused`, `crates/fennec-http/tests/access.rs::a_write_outside_the_rules_is_refused`, `crates/fennec-http/src/access.rs::a_line_that_would_be_read_as_less_is_refused`, `crates/fennec-http/tests/ordered_claims.rs::a_rule_ordering_by_a_value_of_another_kind_gives_no_row`, `crates/fennec-http/tests/access.rs::a_write_under_a_rule_naming_no_field_is_refused_as_a_read_is` |
| 2 | [Fields a rule withholds](#fields-a-rule-withholds) | a scoped caller | `crates/fennec-http/src/access/fields.rs::hold`, `crates/fennec-http/src/access/fields.rs::write`, `crates/fennec-http/src/access/fields.rs::Scope::shown`, `crates/fennec-http/src/access/fields.rs::Scope::shown_schema`, `crates/fennec-http/src/access.rs::Scope::overwrites`, `crates/fennec-http/src/access.rs::Scope::unread`, `crates/fennec-http/src/lib.rs::rules_refuse` | `crates/fennec-http/tests/fields.rs::drawn_statements_tell_nothing_of_what_a_token_is_not_shown`, `crates/fennec-http/tests/fields.rs::a_rule_is_asked_of_no_column_the_list_makes_under_its_field_s_name`, `crates/fennec-http/tests/fields.rs::a_column_s_name_opens_no_field_a_group_reads`, `crates/fennec-http/tests/fields.rs::a_set_guesses_at_nothing_its_row_withholds`, `crates/fennec-http/tests/fields.rs::a_where_over_a_hidden_field_tells_nothing_of_it`, `crates/fennec-http/tests/fields.rs::a_rest_request_tells_nothing_of_a_field_it_may_not_read`, `crates/fennec-http/tests/fields.rs::an_order_reads_the_column_it_names_and_an_expression_of_it_the_field`, `crates/fennec-http/tests/fields.rs::a_disjunctive_facet_counts_the_rows_that_show_it`, `crates/fennec-http/tests/fields.rs::a_write_reads_no_field_its_rows_do_not_show`, `crates/fennec-http/tests/fields.rs::a_row_shows_the_fields_of_the_rules_admitting_it`, `crates/fennec-http/tests/fields.rs::a_field_no_rule_grants_is_not_there` |
| 3 | [Rules reading another collection](#rules-reading-another-collection) | a scoped caller | `crates/fennec-http/src/access.rs::Scope::bound`, `crates/fennec-http/src/access.rs::listed`, `crates/fennec-http/src/access.rs::ring` | `crates/fennec-http/tests/reach.rs::a_rule_s_list_past_the_bound_is_refused`, `crates/fennec-http/tests/reach.rs::rules_reading_each_other_are_refused_at_startup` |
| 4 | [The server's own collections](#the-servers-own-collections) | a scoped caller | `crates/fennec-http/src/access.rs::covers`, `crates/fennec-core/src/declared.rs::own`, `crates/fennec-http/src/access.rs::own_refused`, `crates/fennec-http/src/lib.rs::path_refusal` | `crates/fennec-http/tests/own.rs::a_star_rule_reaches_none_of_the_servers_collections`, `crates/fennec-http/tests/own.rs::the_servers_token_reads_them_and_changes_none`, `crates/fennec-http/tests/own.rs::a_rule_naming_or_reading_one_is_refused_at_startup` |
| 5 | [A token bound to its tenant](#a-token-bound-to-its-tenant) | another tenant | `crates/fennec-http/src/lib.rs::route_tenant`, `crates/fennec-http/src/access.rs::Scope::reaches`, `crates/fennec-http/src/tenants.rs::Tenants::check_scoped_writes` | `crates/fennec-http/tests/tenants.rs::a_token_reaches_only_the_tenant_it_names`, `crates/fennec-http/tests/tenants.rs::a_scoped_write_to_a_tenant_is_checked`, `crates/fennec-shard/tests/router.rs::a_token_for_one_tenant_reaches_no_other_through_the_router` |
| 6 | [Whom a token is for](#whom-a-token-is-for) | another app's token from the same keys | `crates/fennec-http/src/access.rs::Demands::whom`, `crates/fennec-http/src/access.rs::Access::check` | `crates/fennec-http/src/access.rs::whom_a_token_is_for_is_asked_where_told`, `crates/fennec-http/tests/providers.rs::a_token_for_another_issuer_or_audience_is_refused_on_every_route` |
| 7 | [Expiry](#expiry) | a stale token's holder | `crates/fennec-http/src/access.rs::Access::verify`, `crates/fennec-http/src/access.rs::refusal_code`, `crates/fennec-http/src/access.rs::Access::scope`, `crates/fennec-http/src/sse.rs::EXPIRED` | `crates/fennec-http/src/access.rs::only_an_expired_token_is_told_by_its_code`, `crates/fennec-http/src/access.rs::an_exp_past_the_range_ends_nothing_early`, `crates/fennec-http/src/access.rs::a_token_s_times_are_numbers`, `crates/fennec-http/tests/access.rs::a_subscription_ends_when_its_token_expires` |
| 8 | [A token's signature](#a-tokens-signature) | a forger | `crates/fennec-http/src/access.rs::Access::check`, `crates/fennec-http/src/access.rs::read_jwks`, `crates/fennec-http/src/crypto.rs::RsaKey::new`, `crates/fennec-http/src/crypto.rs::RsaKey::verify_sha256`, `crates/fennec-http/src/crypto/p256.rs::P256Key::verify_sha256` | `crates/fennec-http/src/access.rs::a_forged_or_stale_token_is_refused`, `crates/fennec-http/src/access.rs::an_identity_providers_keys_verify_its_tokens`, `crates/fennec-http/src/access.rs::a_jwks_read_half_written_is_read_again_once_whole`, `crates/fennec-http/tests/wycheproof.rs::rsa_pkcs1_sha256_wycheproof_2048`, `crates/fennec-http/src/crypto.rs::rs256_at_each_end_of_the_keys_it_takes`, `crates/fennec-http/tests/es256.rs::every_wycheproof_p256_sha256_case`, `crates/fennec-http/tests/es256.rs::a_jwks_takes_p256_keys_and_passes_over_other_curves`, `crates/fennec-http/tests/es256.rs::a_server_takes_es256_tokens_and_refuses_them_changed` |
| 9 | [Empty and short tokens](#empty-and-short-tokens) | a network peer | `crates/fennec-abi/src/given.rs::secret`, `crates/fennec-abi/src/given.rs::carried`, `crates/fennec-http/src/lib.rs::Config::settled`, `crates/fennec-http/src/lib.rs::short_token`, `crates/fennec-http/src/lib.rs::TOKEN_MIN` | `crates/fennec-http/tests/empty_tokens.rs::an_empty_admin_token_leaves_admin_off`, `crates/fennec-shard/tests/tokens.rs::a_token_set_empty_is_no_token`, `crates/fennec-server/tests/tokens.rs::a_variable_that_is_not_text_is_refused`, `crates/fennec-http/src/lib.rs::a_token_past_loopback_is_32_bytes_at_least`, `crates/fennec-server/tests/tokens.rs::a_short_token_is_refused_outside_loopback` |
| 10 | [Guessing a token](#guessing-a-token) | a network peer; a scoped caller | `crates/fennec-http/src/crypto.rs::ct_eq`, `crates/fennec-http/src/lib.rs::authenticate`, `crates/fennec-http/src/audit.rs::failed_as`, `crates/fennec-http/src/audit.rs::verified_jwt` | `crates/fennec-http/tests/audit.rs::refusals_wait_and_schema_changes_and_refusals_are_logged`, `crates/fennec-http/tests/audit.rs::a_good_jwt_clears_no_count_of_guesses_at_a_servers_token`; no test of `ct_eq`'s time, which `tools/secret_eq_check.py` holds by its callers alone |
| 11 | [A server that asks for no token](#a-server-that-asks-for-no-token) | a page; a network peer | `crates/fennec-http/src/lib.rs::open_refusal`, `crates/fennec-http/src/cors.rs::foreign`, `crates/fennec-http/src/cors.rs::local_host`, `crates/fennec-http/src/lib.rs::exposed`, `crates/fennec-http/src/audit.rs::routed_past_loopback`, `crates/fennec-shard/src/lib.rs::Router::open_node` | `crates/fennec-http/tests/open_servers.rs::a_rebound_name_is_refused_a_read_included`, `crates/fennec-http/tests/open_servers.rs::another_origins_post_is_refused_before_it_runs`, `crates/fennec-server/tests/start.rs::an_open_endpoint_without_a_token_is_refused_before_the_open`, `crates/fennec-shard/tests/cors.rs::a_router_past_loopback_reaches_no_node_that_takes_no_token`, `crates/fennec-shard/tests/cors.rs::a_router_past_loopback_asks_a_node_from_before_whether_it_is_open` |
| 12 | [CORS](#cors) | a page | `crates/fennec-http/src/cors.rs::allows`, `crates/fennec-http/src/cors.rs::vouched`, `crates/fennec-http/src/cors.rs::is_cors_header`, `crates/fennec-shard/src/lib.rs::forwarded_headers` | `crates/fennec-http/tests/api.rs::a_preflight_is_answered_before_the_token_is_asked_for`, `crates/fennec-shard/tests/cors.rs::a_forwarded_answer_tells_the_routers_rule_once`, `crates/fennec-shard/tests/cors.rs::a_router_answers_for_the_origins_it_lets_in_to_an_open_node`, `crates/fennec-shard/tests/cors.rs::a_token_router_tells_an_open_node_the_name_its_client_reached_it_by` |
| 13 | [The router's token and its nodes'](#the-routers-token-and-its-nodes) | a network peer; another tenant | `crates/fennec-shard/src/lib.rs::Router::refused`, `crates/fennec-shard/src/lib.rs::Router::admin`, `crates/fennec-http/src/admin.rs::carries`, `crates/fennec-http/src/lib.rs::admin_query`, `crates/fennec-shard/src/region.rs::Router::elsewhere`, `crates/fennec-shard/src/region.rs::Router::vouches_for` | `crates/fennec-shard/tests/router.rs::refusals`, `crates/fennec-shard/tests/fanout.rs::a_token_bound_to_one_tenant_reaches_no_query_across_them`, `crates/fennec-shard/tests/refusals.rs::a_router_tells_no_one_it_cannot_vouch_for_which_tenants_exist` |
| 14 | [A tenant's hook secrets](#a-tenants-hook-secrets) | another tenant; a data token | `crates/fennec-http/src/tenant_hooks.rs::Store`, `crates/fennec-http/src/tenant_hooks.rs::Store::is_current`, `crates/fennec-http/src/tenant_hooks.rs::Store::set_aside`, `crates/fennec-http/src/admin.rs::handle` | `crates/fennec-http/tests/tenant_hooks.rs::a_tenants_secrets_are_set_listed_and_exported_by_its_admin_alone`, `crates/fennec-http/tests/tenant_hooks.rs::a_file_put_in_place_under_a_running_node_is_armed_by_no_secret_before_it`, `crates/fennec-http/tests/tenant_hooks.rs::a_sidecar_that_does_not_read_is_set_aside_never_removed` |
| 15 | [A webhook's event](#a-webhooks-event) | a webhook's sender | `crates/fennec-http/src/hooks.rs::verified`, `crates/fennec-http/src/crypto.rs::HmacKey`, `crates/fennec-http/src/hooks.rs::hook_of` | `crates/fennec-http/src/hooks.rs::a_timestamp_past_the_tolerance_is_stale`, `crates/fennec-http/src/hooks.rs::each_scheme_verifies_its_senders_example`, `crates/fennec-server/tests/hooks.rs::a_stripe_event_is_taken_once_by_its_key`; no test of `SKEW_MS` in a hook's `keep`, which the 1-day floor decides today |
| 16 | [A body's ceiling](#a-bodys-ceiling) | a network peer | `crates/fennec-http/src/lib.rs::body_ceiling`, `crates/fennec-http/src/http.rs::read_head`, `crates/fennec-http/src/http.rs::chunked_framing`, `crates/fennec-http/src/http.rs::read_onto` | `crates/fennec-http/tests/tenants.rs::only_an_import_carrying_the_admin_token_is_read_past_the_data_ceiling`, `crates/fennec-http/tests/chunked.rs::a_framing_read_two_ways_is_refused_and_the_connection_closed`, `crates/fennec-http/src/http.rs::a_declared_chunk_grows_the_body_only_as_its_bytes_come` |
| 17 | [A slow client and the connection cap](#a-slow-client-and-the-connection-cap) | a network peer | `crates/fennec-http/src/conn.rs::Paced::timed`, `crates/fennec-http/src/conn.rs::MIN_RATE`, `crates/fennec-http/src/accept.rs::Slot::take`, `crates/fennec-http/src/accept.rs::no_thread` | `crates/fennec-http/tests/server.rs::a_trickled_body_is_cut`, `crates/fennec-http/tests/server.rs::a_trickled_head_is_cut_at_its_deadline`, `crates/fennec-http/tests/server.rs::connection_limit_refuses_extra_connections`, `crates/fennec-http/tests/api.rs::a_connection_with_no_thread_is_answered_503_and_told_when_to_come_back` |
| 18 | [TLS served](#tls-served) | a network peer on the path | `crates/fennec-http/src/conn.rs::from_flags`, `crates/fennec-http/src/conn.rs::Conn::open`, `crates/fennec-http/src/conn.rs::Conn::secured` | `crates/fennec-http/tests/tls.rs::plain_http_is_told_to_ask_over_https`, `crates/fennec-http/tests/tls.rs::a_handshake_past_its_bound_is_closed` |
| 19 | [TLS dialed](#tls-dialed) | a stand-in on the path | `crates/fennec-http/src/dial.rs::tls_of`, `crates/fennec-http/src/dial.rs::secure`, `crates/fennec-http/src/dial.rs::trust_ca`, `crates/fennec-tls/src/lib.rs::Client::dial_within` | `crates/fennec-http/tests/dials.rs::a_name_the_certificate_does_not_hold_is_refused_before_a_byte_is_sent`, `crates/fennec-http/tests/dials.rs::a_handshake_never_answered_is_a_timeout_at_the_dial_s_bound` |
| 20 | [Idempotency keys](#idempotency-keys) | a scoped caller | `crates/fennec-http/src/idempotent.rs::key`, `crates/fennec-http/src/access.rs::Scope::authority`, `crates/fennec-http/src/idempotent.rs::answered` | `crates/fennec-http/tests/idempotency.rs::a_key_is_for_one_request_one_user_and_a_write_that_landed`, `crates/fennec-http/tests/idempotency.rs::a_key_is_replayed_only_to_a_caller_of_the_same_authority` |
| 21 | [A scoped caller's rate](#a-scoped-callers-rate) | a scoped caller | `crates/fennec-http/src/rate.rs::admitted`, `crates/fennec-http/src/rate.rs::keyed` | `crates/fennec-http/tests/request_rate.rs::a_caller_past_the_rate_is_told_its_wait_and_nothing_of_it_runs` |
| 22 | [MCP's tools](#mcps-tools) | a scoped caller's agent; a page | `crates/fennec-http/src/mcp/mod.rs::admit`, `crates/fennec-http/src/mcp/mod.rs::admitted`, `crates/fennec-http/src/mcp/tools.rs::read_served`, `crates/fennec-http/src/mcp/tools.rs::write` | `crates/fennec-http/tests/mcp.rs::a_scoped_token_s_agent_sees_what_its_query_sees`, `crates/fennec-http/tests/mcp.rs::a_callers_rate_is_its_own_in_each_tenant_through_the_endpoint` |
| 23 | [The studio page](#the-studio-page) | a page; a stored row | `crates/fennec-http/src/studio.rs::Studio::new`, `crates/fennec-http/src/studio.rs::guarded`, `studio/statements.js::enclosed`, `studio/statements.js::filter` | `crates/fennec-server/tests/studio.rs::the_studio_is_served_with_its_headers`, `studio/test/e2e.test.mjs::embedded in an app: the session it hands over, never stored, and no form to sign in with`, `studio/test/statements.test.mjs::a cell is written by id, the value a parameter, the count required` |
| 24 | [The desktop app's window](#the-desktop-apps-window) | a page loaded in the app | `integrations/studio-desktop/src/bun/session.ts::sessionPreload`, `integrations/studio-desktop/src/bun/windows.ts::holdTo`, `integrations/studio-desktop/src/bun/opener.ts::newWindowPreload`, `integrations/studio-desktop/src/bun/env.ts::serverEnvironment` | `integrations/studio-desktop/test/session.test.ts::a page that is not the server's gets nothing: any other origin, a lookalike, another scheme or port`, `integrations/studio-desktop/test/process.test.ts::a window's server: loopback, any port, the token in its environment and in no argument, and a stop that is its shutdown` |
| 25 | [A file's bytes](#a-files-bytes) | whoever hands the process a file | `crates/fennec-core/src/engine.rs::Rec::holds`, `crates/fennec-core/src/codec.rs::MAX_DEPTH`, `crates/fennec-core/src/codec.rs::take`, `crates/fennec-core/src/schema.rs::Schema::decode` | `crates/fennec-core/tests/persist.rs::a_page_lost_inside_a_synced_vector_record_refuses_the_open`, `crates/fennec-core/src/codec.rs::a_value_nests_no_deeper_than_json_may_be_written`, `crates/fennec-core/src/codec.rs::a_count_of_items_past_usize_is_refused`, `crates/fennec-core/tests/damage.rs::a_schema_past_the_languages_ranges_is_refused_where_a_file_is_opened_and_applied` |
| 26 | [A sealed archive's bytes](#a-sealed-archives-bytes) | whoever reads or writes where archives are kept | `crates/fennec-archive/src/seal.rs::Frames::aad`, `crates/fennec-archive/src/seal.rs::begin`, `crates/fennec-archive/src/seal.rs::vouched_in`, `crates/fennec-archive/src/seal.rs::open_frames`, `crates/fennec-archive/src/seal.rs::open_whole`, `crates/fennec-archive/src/archive.rs::Archive::held`, `crates/fennec-archive/src/archive.rs::entries` | `crates/fennec-archive/src/seal.rs::a_frame_from_another_file_does_not_open`, `crates/fennec-archive/src/seal.rs::frames_out_of_place_do_not_open`, `crates/fennec-archive/src/seal.rs::frames_sealed_again_after_a_cut_do_not_splice_with_those_cut`, `crates/fennec-archive/src/seal.rs::the_head_is_the_first_frames_and_a_version_is_named`, `crates/fennec-archive/src/seal.rs::each_file_seals_under_its_own_key`, `crates/fennec-archive/src/seal.rs::a_frame_holds_a_mebibyte_at_most`, `crates/fennec-archive/tests/archive.rs::a_sealed_archive_restores_with_its_key_and_nothing_else`, `crates/fennec-archive/tests/archive.rs::a_segment_renamed_into_anothers_place_is_refused`, `crates/fennec-archive/tests/archive.rs::an_image_and_a_backup_do_not_stand_in_for_each_other`, `crates/fennec-archive/tests/node_archive.rs::a_tenants_archive_copied_over_anothers_is_refused`, `crates/fennec-archive/tests/node_archive.rs::presence_and_began_edited_are_refused` |
| 27 | [A primary's stream](#a-primarys-stream) | a primary, or a stand-in on a plain path | `crates/fennec-core/src/engine.rs::Database::apply_records`, `crates/fennec-core/src/engine.rs::Database::land_applied`, `crates/fennec-http/src/replication.rs::kind_head`, `crates/fennec-http/src/replication.rs::kind_body`, `crates/fennec-http/src/replication.rs::decode`, `crates/fennec-http/src/replication.rs::read_head`, `crates/fennec-http/src/replication.rs::Follower::session_caught` | `crates/fennec-core/tests/replica.rs::a_record_of_an_unknown_kind_or_failing_its_sum_is_refused_and_none_of_it_applied`, `crates/fennec-core/src/engine/unwinding.rs::a_panic_anywhere_in_applying_a_record_puts_it_back_whole`, `crates/fennec-core/tests/damage.rs::a_primarys_record_nesting_past_the_limit_is_refused_by_its_replica`, `crates/fennec-http/src/replication.rs::a_message_is_held_in_its_length_and_its_kind_bound`, `crates/fennec-http/src/replication.rs::a_message_is_held_as_it_comes_not_as_it_was_announced`, `crates/fennec-http/tests/message_peak.rs::a_message_holds_twice_its_length_and_three_times_what_came`, `crates/fennec-http/tests/replication.rs::a_panic_applying_a_write_ends_the_follower_and_never_its_halt`; no test of a count of writes past its message, a head past 64 KiB or a panic outside `apply` |
| 28 | [A replica's request](#a-replicas-request) | a network peer posing as a replica | `crates/fennec-http/src/replication.rs::Replication::authorized`, `crates/fennec-http/src/lib.rs::route_tenant`, `crates/fennec-http/src/replication.rs::handle_tenant`, `crates/fennec-http/src/node_stream.rs::handle`, `crates/fennec-core/src/history.rs::History::continues` | `crates/fennec-http/tests/empty_tokens.rs::an_empty_replication_token_opens_no_stream`, `crates/fennec-http/tests/primaries.rs::a_tenants_copy_is_promoted_by_the_admin_alone`, `crates/fennec-http/tests/replication.rs::a_promoted_replica_forks_and_the_old_primary_rejoins_under_it`, `crates/fennec-core/src/history.rs::a_history_continues_up_to_where_it_was_left` |
| 29 | [PostgreSQL dialed](#postgresql-dialed) | a PostgreSQL server, or a stand-in | `crates/fennec-wire/src/proto.rs::read_message`, `crates/fennec-wire/src/client.rs::Url::parse_in`, `crates/fennec-wire/src/client.rs::RequireAuth`, `crates/fennec-wire/src/client.rs::Scram::last`, `crates/fennec-wire/src/client.rs::ServerFinal::verify`, `crates/fennec-wire/src/client.rs::negotiate`, `crates/fennec-wire/src/client.rs::peer_text`, `crates/fennec-import/src/follow.rs::ensure_copy` | `crates/fennec-wire/src/proto.rs::a_message_s_length_is_held_to_the_protocol_and_never_aborts`, `crates/fennec-wire/tests/tls.rs::off_this_machine_the_default_checks_the_certificate`, `crates/fennec-wire/tests/client.rs::an_authentication_ok_before_any_exchange_is_refused_where_a_password_is_held`, `crates/fennec-wire/tests/client.rs::a_password_goes_in_clear_only_where_the_string_says_so`, `crates/fennec-wire/tests/client.rs::the_client_refuses_a_server_signature_it_cannot_verify`, `crates/fennec-wire/tests/client.rs::scram_refuses_a_cheap_proof_its_own_nonce_and_an_extension`, `crates/fennec-wire/tests/client.rs::scram_refuses_iterations_past_the_bound`, `crates/fennec-wire/tests/tls.rs::a_sign_in_over_tls_is_bound_to_the_servers_certificate`, `crates/fennec-wire/tests/tls.rs::bytes_after_the_servers_s_are_never_read_as_the_servers`, `crates/fennec-wire/tests/tls.rs::verify_full_refuses_a_name_the_certificate_does_not_hold_before_a_byte_is_sent`, `crates/fennec-server/tests/follow.rs::a_copy_held_up_holds_up_no_request_nor_the_shutdown`, `crates/fennec-import/src/follow.rs::a_keepalive_moves_no_confirmed_position_on_a_stream_not_proven`; no test of a forged `Commit`'s end on a stream not proven, which is confirmed |
| 30 | [A SQLite file](#a-sqlite-file) | whoever hands the importer a file | `crates/fennec-import/src/sqlite.rs::Pager::payload`, `crates/fennec-import/src/sqlite.rs::Reached`, `crates/fennec-import/src/sqlite.rs::Walk::cells_apart`, `crates/fennec-import/src/sqlite.rs::MIN_USABLE` | `crates/fennec-import/tests/sqlite.rs::a_payload_longer_than_the_file_is_refused_before_it_is_allocated`, `crates/fennec-import/tests/sqlite.rs::a_page_reached_twice_is_refused_not_walked_for_ever`, `crates/fennec-import/tests/sqlite.rs::an_overflow_chain_that_cycles_is_refused`, `crates/fennec-import/tests/sqlite.rs::a_leaf_naming_one_cell_again_and_again_is_refused_holding_a_page`, `crates/fennec-import/tests/sqlite.rs::a_cell_sharing_bytes_or_outside_the_cell_area_is_refused`, `crates/fennec-import/tests/sqlite.rs::a_page_under_sqlites_usable_floor_is_refused`, `crates/fennec-import/tests/sqlite.rs::a_hot_rollback_journal_is_refused` |
| 31 | [The browser module's memory](#the-browser-modules-memory) | the embedding page; a stored image | `crates/fennec-wasm/src/lib.rs::with_slot`, `crates/fennec-wasm/src/lib.rs::str_from`, `crates/fennec-wasm/src/lib.rs::fennec_alloc`, `crates/fennec-wasm/src/lib.rs::boxed`, `web/fennec.js::lengthOf`, `web/fennec.js::guarded` | `crates/fennec-wasm/src/lib.rs::text_that_is_not_utf8_reads_as_from_utf8_lossy_reads_it`, `crates/fennec-wasm/src/lib.rs::an_allocation_past_isize_max_is_refused`, `web/fennec.test.js::a length that is no length is refused before the module is handed it`, `web/fennec.test.js::after the module traps every call says to open the database again`, `web/fennec.test.js::an address past 2 GiB is read as the unsigned one it is`, `crates/fennec-wasm/src/lib.rs::an_answer_the_memory_has_no_room_for_is_a_null`, `web/fennec.test.js::an answer past the module's memory is refused, what the statement wrote standing`, `web/fennec.test.js::an image whose load has no room in the module's memory is refused, never taken for no database`; no test of a handle the module never gave, nor of the glue's write's answer to an allocation the page's memory refuses |
| 32 | [The native library and the sync](#the-native-library-and-the-sync) | the embedding app; the server a replica syncs with | `crates/fennec-ffi/src/lib.rs::native`, `crates/fennec-ffi/src/lib.rs::call`, `crates/fennec-ffi/src/lib.rs::text`, `crates/fennec-ffi/src/jni.rs::array_len`, `crates/fennec-ffi/src/jni.rs::guarded`, `crates/fennec-abi/src/sync/mod.rs::said`, `crates/fennec-abi/src/sync/sse.rs::held` | `crates/fennec-ffi/src/lib.rs::a_panic_stops_at_the_boundary`, `crates/fennec-ffi/tests/ffi.rs::an_error_is_its_code_and_its_json`, `crates/fennec-ffi/tests/ffi.rs::a_closed_handle_is_refused_and_never_reused`, `crates/fennec-ffi/src/jni.rs::an_answer_no_jvm_array_holds_is_a_query_error_never_cut`, `crates/fennec-ffi/src/jni.rs::a_panic_in_a_jni_functions_own_work_is_answered_never_unwound`, `crates/fennec-abi/src/sync/mod.rs::an_answer_says_its_quota_and_its_wait_or_nothing`, `crates/fennec-abi/src/sync/sse.rs::an_event_is_held_to_the_figure` |
| 33 | [A page's sealed persistence](#a-pages-sealed-persistence) | whoever reads or edits the browser's storage | `web/fennec.js::aad`, `web/fennec.js::seal`, `web/fennec.js::restoreNow`, `web/fennec.js::#loadPersist` | `web/fennec.persist.test.js::a sealed database restores with its key and nothing else`, `web/fennec.persist.test.js::a sealed store cut short opens as it stood or as the page went on, never spliced`, `web/fennec.sync.test.js::a store that does not open under the key given is kept with its writes, and the right key sends them` |
| 34 | [FennecQL's text](#fennecqls-text) | any client | `crates/fennec-ql/src/parser.rs::Parser::deepen`, `crates/fennec-ql/src/parser.rs::Parser::sink`, `crates/fennec-core/src/query.rs::MAX_EXPR_DEPTH`, `crates/fennec-core/src/query.rs::AndChain`, `crates/fennec-ql/src/parser.rs::Parser::int_in`, `crates/fennec-core/src/query.rs::param_list` | `crates/fennec-ql/src/lib.rs::expression_depth_is_bounded`, `crates/fennec-ql/src/lib.rs::a_chain_stacks_over_what_came_before_it`, `crates/fennec-http/src/api.rs::the_query_string_is_held_to_the_expression_limit`, `crates/fennec-core/tests/in_param.rs::the_list_is_bounded_and_must_be_one` |
| 35 | [Started as root](#started-as-root) | a bug reached over a connection | `crates/fennec-server/src/user.rs::become_user`, `crates/fennec-server/src/user.rs::wanted`, `crates/fennec-server/src/user.rs::hand_over` | `crates/fennec-server/tests/user.rs::a_user_the_server_cannot_become_is_refused_before_anything_is_opened`, `crates/fennec-server/src/user.rs::a_hand_over_changes_only_the_inode_it_found`, `crates/fennec-server/src/user.rs::a_link_in_a_files_place_is_not_followed`; no test of the drop itself, which CI, never root, cannot make |
| 36 | [An install](#an-install) | a registry or mirror; a damaged download | `site/install.sh::main`, `site/install.ps1::Get-FennecAsset`, `tools/homebrew-formula.py::render` | `site/test_install.sh::tampered: installs nothing`, `tools/test_homebrew_formula.py::test_every_platform_gets_its_own_tarball_and_sum`; no test of a `.deb` or `.rpm` refusing a changed byte, which neither is checked for as it installs |
| 37 | [A release's provenance](#a-releases-provenance) | a step of the build; a token that publishes; whoever replaces an asset and its sum together | `.github/workflows/release.yml::binaries`, `.github/workflows/release.yml::publish`, `.github/workflows/packages.yml::npm`, `tools/workflow_check.py::check_text`, `tools/release-verify.sh::verified` | `tools/test_workflow_check.py::test_each_build_beside_a_write`, `tools/test_workflow_check.py::test_a_job_with_an_undeclared_token_is_named`, `tools/test_release_verify.py::test_a_missing_attestation`, `tools/test_release_verify.py::test_a_wrong_signer` |
| 38 | [Dependencies](#dependencies) | a crate, package or action from outside | `tools/deps_check.py::check`, `tools/deps_check.py::check_tls`, `tools/osv_check.py::npm_findings`, `tools/osv_check.py::npm_gate` | `tools/test_osv_check.py::test_npm_ignore`, `tools/test_release_verify.py::test_release_writes_nothing_before_the_audit`; no test of `tools/deps_check.py` itself, which CI runs bare |
| 39 | [Another local user](#another-local-user) | a co-tenant on the host; a second process | `crates/fennec-abi/src/lock.rs::hold`, `crates/fennec-core/src/fs.rs::private`, `crates/fennec-core/src/fs.rs::create_private`, `crates/fennec-core/src/fs.rs::create_like`, `crates/fennec-core/src/fs.rs::create_dir_private`, `crates/fennec-core/src/fs.rs::still_named`, `crates/fennec-http/src/owner_only.rs::restrict`, `tools/file_create_check.py::check` | `crates/fennec-abi/src/lock.rs::another_process_is_refused_while_one_holds_it`, `crates/fennec-abi/src/lock.rs::a_lock_file_is_made_its_owners_alone_or_as_its_database`, `crates/fennec-core/src/fs.rs::files_are_made_their_owners_alone_and_keep_their_mode`, `crates/fennec-core/src/fs.rs::a_link_at_a_side_files_name_is_never_followed`, `crates/fennec-http/tests/modes.rs::files_are_made_their_owners_alone_and_keep_their_mode`, `crates/fennec-cli/tests/lock.rs::what_the_program_makes_is_its_owners_alone_and_keeps_its_mode`, `crates/fennec-http/tests/tenant_hooks.rs::a_tenants_secrets_are_set_listed_and_exported_by_its_admin_alone`, `crates/fennec-cli/tests/tokens.rs::a_new_key_is_its_owner_s_alone` |
| 40 | [Secrets kept out of logs](#secrets-kept-out-of-logs) | whoever reads the logs or a trace collector | `crates/fennec-http/src/audit.rs::refusal`, `crates/fennec-http/src/audit.rs::hook_refused`, `crates/fennec-http/src/statements.rs::shape` | `crates/fennec-server/tests/hooks.rs::a_stripe_event_is_taken_once_by_its_key`, `crates/fennec-server/tests/hooks.rs::a_short_secret_is_warned_of_and_taken`, `crates/fennec-server/tests/tracing.rs::a_durable_write_is_traced_through_the_lock_the_disk_and_the_replicas`; no test that a refused token's value is never logged |
| 41 | [The system's randomness](#the-systems-randomness) | anyone predicting or forcing a nonce used twice | `crates/fennec-http/src/crypto.rs::system_random`, `crates/fennec-http/src/crypto/unix.rs::fill`, `crates/fennec-http/src/crypto/windows.rs::fill`, `crates/fennec-http/src/crypto.rs::id_u64` | `crates/fennec-http/src/crypto.rs::no_randomness_refuses_nonces_and_names_ids`, `crates/fennec-http/src/crypto.rs::randomness_needs_no_descriptor`, `crates/fennec-archive/src/seal.rs::no_randomness_refuses_a_seal`, `crates/fennec-archive/src/seal.rs::frames_sealed_back_to_back_take_their_own_nonces`; no test of `fill` answering nothing, nor of the `/dev/urandom` fallback |
| 42 | [Secrets wiped from memory](#secrets-wiped-from-memory) | whoever reads what the process let go: a core dump, swap, a block handed out again | `crates/fennec-http/src/crypto.rs::wipe`, `crates/fennec-http/src/crypto.rs::Sha256::drop`, `crates/fennec-http/src/crypto.rs::Secret`, `crates/fennec-archive/src/seal.rs::Key::drop`, `crates/fennec-archive/src/seal.rs::Frames::drop`, `crates/fennec-http/src/tenant_hooks.rs::Parsed` | `crates/fennec-http/tests/wipe.rs::a_hash_is_wiped_as_it_drops`, `crates/fennec-http/tests/wipe.rs::an_hmac_key_is_wiped_as_it_drops`, `crates/fennec-http/tests/wipe.rs::a_sealing_key_is_wiped_as_it_drops`, `crates/fennec-archive/src/seal.rs::frames_wipe_their_key_as_they_drop`, `crates/fennec-http/tests/wipe.rs::a_secret_held_as_text_is_wiped_as_it_drops`, `crates/fennec-http/tests/wipe.rs::a_followers_token_is_wiped_as_it_drops`, `crates/fennec-http/tests/wipe.rs::a_replication_token_is_wiped_as_it_drops`, `crates/fennec-http/src/tenant_hooks.rs::no_block_a_node_lets_go_holds_a_hooks_secret`, `crates/fennec-shard/src/directory.rs::a_nodes_token_is_moved_out_of_its_row`, `crates/fennec-http/tests/wipe.rs::a_text_nothing_wipes_is_found_as_it_is_let_go`, `crates/fennec-http/tests/wipe.rs::a_verified_tokens_text_is_wiped_as_the_cache_lets_it_go`, `crates/fennec-http/tests/wipe.rs::no_block_a_jwks_files_read_lets_go_holds_its_text`, `crates/fennec-http/tests/wipe.rs::no_block_a_jwks_files_read_again_lets_go_holds_its_text`, `crates/fennec-http/tests/wipe.rs::no_block_a_jwks_files_read_lets_go_holds_its_k_as_parsed`, `crates/fennec-http/tests/wipe.rs::no_block_a_jwks_files_read_lets_go_holds_its_key_decoded`, `crates/fennec-http/tests/wipe.rs::no_block_a_key_files_read_lets_go_holds_its_text`, `crates/fennec-http/tests/wipe.rs::base64_refused_half_way_wipes_what_it_had_decoded`, `crates/fennec-http/src/hooks.rs::a_hooks_secret_file_is_wiped_once_its_key_is_made`, `crates/fennec-http/src/hooks.rs::a_hooks_whsec_key_is_wiped_once_its_mac_key_is_made`, `crates/fennec-http/src/hooks.rs::the_stand_ins_seed_is_wiped_once_its_key_is_made`, `crates/fennec-archive/src/seal.rs::a_generated_key_wipes_the_random_bytes_it_was_made_of`, `crates/fennec-archive/src/seal.rs::a_key_read_from_hex_wipes_the_bytes_it_read`, `crates/fennec-http/src/crypto.rs::an_hmac_keys_making_wipes_the_blocks_it_made`, `crates/fennec-http/src/crypto.rs::pbkdf2_wipes_its_last_rounds_mac`, `crates/fennec-wire/src/client.rs::scram_wipes_its_keys_once_it_has_the_proof`; no test that the optimizer kept the stores, which a test reading the block cannot see (the first, inlined build's machine code was read), nor that a run a function wipes on its stack left no other copy there: its case reads the run where the wipe ran (`crypto::left`) |
| 43 | [An S3 store's answers](#an-s3-stores-answers) | an S3-compatible store, or a stand-in on its path | `crates/fennec-http/src/http/answer.rs::read_head`, `crates/fennec-http/src/http/answer.rs::read_body`, `crates/fennec-bucket/src/answer.rs::read_head`, `crates/fennec-bucket/src/answer.rs::read_body`, `crates/fennec-bucket/src/lib.rs::fits`, `crates/fennec-bucket/src/lib.rs::Tries::renew`, `crates/fennec-bucket/src/wire.rs::quiet`, `crates/fennec-bucket/src/xml.rs::list_page`, `crates/fennec-bucket/src/xml.rs::error`, `crates/fennec-bucket/src/lib.rs::scrubbed`, `crates/fennec-bucket/src/lib.rs::scrub`, `crates/fennec-bucket/src/wire.rs::connect_within`, `crates/fennec-bucket/src/sign.rs::signing_key`, `crates/fennec-bucket/src/container.rs::parse`, `crates/fennec-bucket/src/container.rs::Endpoint::from_env`, `crates/fennec-bucket/src/container.rs::read_token`, `crates/fennec-bucket/src/wire.rs::REQUEST`, `crates/fennec-bucket/src/lib.rs::Pages`, `crates/fennec-bucket/src/lib.rs::EMPTY_PAGES_MOST`, `crates/fennec-bucket/src/lib.rs::Address::parse` | `crates/fennec-bucket/tests/hostile.rs::a_hostile_listing_is_refused`, `crates/fennec-bucket/tests/hostile.rs::a_huge_size_is_held_by_the_reader`, `crates/fennec-bucket/tests/hostile.rs::an_endless_body_is_cut_at_its_bound`, `crates/fennec-bucket/src/answer.rs::a_head_past_its_bounds_or_ambiguous_is_refused`, `crates/fennec-http/src/http/answer.rs::chunks_are_framed_as_the_server_reads_them`, `crates/fennec-http/src/http/answer.rs::extensions_and_trailers_are_held_to_one_budget`, `crates/fennec-bucket/tests/client.rs::a_rest_that_is_not_the_objects_is_refused`, `crates/fennec-bucket/tests/retries.rs::a_read_cut_after_its_patience_goes_on_where_it_moved`, `crates/fennec-bucket/tests/retries.rs::a_connection_written_past_its_answer_is_not_reused`, `crates/fennec-bucket/src/lib.rs::a_kept_connection_its_store_ended_is_not_taken_again`, `crates/fennec-bucket/src/xml.rs::a_hostile_listing_is_refused`, `crates/fennec-bucket/src/sign.rs::the_signer_meets_aws_vectors`, `crates/fennec-bucket/src/sign.rs::the_signing_keys_steps_are_wiped`, `crates/fennec-bucket/tests/secrets.rs::neither_the_secret_nor_the_token_reaches_an_error_or_a_log_line`, `crates/fennec-bucket/src/lib.rs::a_stores_echo_of_a_secret_is_taken_out`, `crates/fennec-bucket/src/lib.rs::an_answer_is_scrubbed_of_the_pair_its_call_signed_with`, `crates/fennec-bucket/src/wire.rs::localhost_is_dialed_only_at_its_loopback_addresses`, `crates/fennec-bucket/tests/container.rs::localhost_is_reached_only_on_this_machine`, `crates/fennec-bucket/tests/container.rs::a_pair_that_expired_while_it_was_fetched_is_refused`, `crates/fennec-bucket/tests/container.rs::a_hostile_failing_or_silent_endpoint_is_refused_within_its_bound`, `crates/fennec-bucket/src/container.rs::the_endpoint_is_the_agent_or_this_machine_unless_https`, `crates/fennec-bucket/tests/retries.rs::a_hung_request_is_cut_at_its_bound`, `crates/fennec-bucket/tests/hostile.rs::pages_of_nothing_that_never_end_are_refused`, `crates/fennec-bucket/tests/container.rs::a_token_file_that_cannot_be_sent_asks_nothing`, `crates/fennec-bucket/src/xml.rs::a_reference_is_its_digits_alone`; no test that a redirect is not followed, nor of a store's certificate, which is fennec-http's dial's (row 19) |

## Not defended

Said plainly, and in SECURITY.md's
[documented behaviour](../../SECURITY.md#what-is-documented-behaviour-not-a-vulnerability)
where an operator meets it:

- **The server's own user, and root on the host.** The live file is
  plain on disk; only an archive or a backup is sealed. Whoever reads the
  file, its sync log, the audit log, the process's memory, its swap or a
  core dump has the data in them, and every key and token the process
  holds then: one is wiped as it is let go, never while it is held
  ([Secrets wiped from memory](#secrets-wiped-from-memory)). On Linux and
  macOS every file fennec-server and `fennec` make is made `0600` by the
  call that makes it, whatever the umask, and every directory `0700` (#678, G14 F5; up to
  0.2.0 each took the umask's mode, usually readable by every user), and a
  TLS or sealing key others may read is warned of: another user reads
  none of them. Not held off: anything running as the server's user or as
  root; a file 0.2.0 or before made, or one its operator gave a wider
  mode, which keeps it; a copy made elsewhere; a user who may write the
  directory a database is in, trusted with its files as one who may
  replace the database itself; and what the process list shows, a
  password in `--follow`'s connection string among it.
- **Whoever holds the server's token** owns the database: every row,
  every schema, `append-only` collections included. On a node, the admin
  token reads every tenant and every hook secret; on a router, its token
  reaches every node's admin token through the directory. *Not defended*:
  a node's `--replication-token` reads every tenant of every node sharing
  it, the node stream (`POST /_replication/tenants`) included, which needs
  no tenant's name. Per-tenant tokens would conflict with the one node
  stream and with a standby following every tenant; a node identity by
  mutual TLS is a 1.x idea.
- **Denial of service by work a client may ask for.** An authenticated
  client can ask for work that costs memory and time (`--max-memory` is
  fennec-server's bound); a peer holding many connections, each in its
  time, takes the slots a newcomer is refused for; a body to its ceiling
  is read before its token is refused. SECURITY.md lists each.
- **Side channels beyond the comparison of secrets.** Secrets are compared
  in constant time (`crypto::ct_eq`), their lengths aside; nothing else is
  claimed: the time a `match` or an index walk takes grows with rows the
  caller cannot read, cache timing is not considered, and RSA and P-256
  verification run on public values in variable time.
- **What the operator chose**: fennec-server's `--insecure`,
  `--http-cors '*'`, `--jwt-unbound-tenants`, `--jwt-require-exp off`, no
  `--jwt-issuer`, a short webhook secret, an `sslmode` short of
  `verify-full` (the default off this machine; `prefer` on it), plain HTTP
  without `--tls-cert`, a router dialing its nodes over `http://`, and
  `--insecure` on a router and the open node behind it.
- **Revocation.** The server keeps no list of revoked tokens; a token is
  good until its `exp`, and no leeway is given either side of it.
- **Rollback of what is stored where the attacker can write it**: a
  sealed segment cut at a frame's edge, a page's store cut at a record's
  edge, an older copy of a file, an archive, a tenant's line or a page's
  whole store put back, a later file deleted, one backup or one database's
  archive put in another's place. Since #677 and #679 a sealed file names
  what it is, its frames and a page's records are chained, and each is
  held to its name, place and order: a splice, a renamed segment, another
  tenant's or archive's file and an image read as a backup are refused
  (see the [open questions](#open-questions)).
- **The browser, the OS and the toolchain**: a compromised browser, a
  script of the page's own origin (it holds the page's `CryptoKey` as the
  page does), the Rust compiler, rustls and ring (pinned by version, not
  audited here), the desktop app's runtime.

## Each boundary

### Scoped tokens

*Protects* the rows and collections outside a token's rules. *Against* a
scoped caller using a failing term over a hidden row as an oracle, an
upsert's `else set` reading a row it may not update, `explain` counting
rows before the rules, or a write landing outside its filter. *Enforced*
by `scoped()`, every path that runs a scoped statement, which rewrites it
through `Scope::rewrite_with` (refusing `explain` and schema statements),
`access::and` putting the rules ahead of every term of the caller's, and
the `Check` hook judging every written row a second time
(`before_upsert`, `before_write`). And *against* a policy that holds less
than its author wrote, which v0.2.0 and 1.0.0-rc.1 started on in silence:
the start refuses a line it would read as less than it says (`rule`,
`one_collection`: a claim inside a text, a whole grant beside a field list,
a list of collections, a file behind a byte order mark), an order admits no
value of another kind than the claim's or the rule's own (`kind_held`), a
rule's field no collection holds refuses the write (`read`), and the log
names an `append-only` line and an order that hold nothing
(`calls::log_unheld`). *Not defended*: timing (a `match` or a
walk still costs by rows the caller cannot read), amounts within a field
list, and the server token, which `append-only` does not bind.
Long form: [access.md](access.md#scoped-tokens).

### Fields a rule withholds

*Protects* the fields a read rule does not show: their values, their types
and whether they are there. *Against* a scoped caller using `where`,
`order`, `group`, `set` or `returning` over a hidden field as an oracle, or
carrying a hidden value into a shown one. *Enforced* by `fields::hold` and
`fields::write`, which guard or refuse each use before the rules are ANDed
in, `Scope::shown` and `Scope::shown_schema`, which mask rows and schema
answers, `Scope::overwrites` and `Scope::unread`, which judge a field a `set`
names over a row that withholds it whatever the row holds, and
`rules_refuse`, which answers by the rules a REST request its route refused by
a field's type. *Not defended*: timing; `id` is always shown; which rows a
rule's own filter admits, whatever field it reads; a token granted `insert`
names any field, and is told the type of one its value does not fit; one that
may change a json field on a row that withholds it is told, writing a path
into it, what kind of value stands on the way.
[access.md](access.md#field-lists).

### Rules reading another collection

*Protects* the rows of the collection a rule reads through. *Against* a
scoped caller growing a rule's `in` list past its bound so that a cut list
would let it in, or a policy whose rules read each other. *Enforced* by
`Scope::bound`, answering each list under the lock, `access::listed`,
refusing one past `MAX_CLAIM_VALUES` rather than cutting it, and
`access::ring`, refusing rings at startup. *Not defended*: availability
(a list past its bound is a refusal). [access.md](access.md#rules-reading-another-collection).

### The server's own collections

*Protects* `_idempotency`, `_consumers`, the webhook events and every
other `_` collection. *Against* a scoped caller's `*` rule, a rule naming
one, or the server's token writing one by statement. *Enforced* by
`access::covers` and fennec-core's `declared::own` (a `*` reaches none),
`access::own_refused` (no statement makes, changes or writes one) and
`path_refusal` (answered as a missing collection on every route). *Not
defended*: the server's token reads them. [access.md](access.md#the-servers-own-collections).

### A token bound to its tenant

*Protects* each tenant's file on a `--dir` node. *Against* one tenant's
scoped token sent to `/t/<other>/`, directly or through the router.
*Enforced* by `route_tenant` asking `Scope::reaches` before the tenant is
looked up, and every tenant's database installing the `Check` hook
(`Tenants::check_scoped_writes`). *Not defended*: there is no admin token
of a tenant's own -- the node's tokens reach every tenant -- and
fennec-server's `--jwt-unbound-tenants` lets a token naming none reach
all. [access.md](access.md#tenant-binding).

### Whom a token is for

*Protects* an app's data from tokens the same keys signed for another
app, project or client. *Enforced* by `Demands::whom`, asking `iss`, `aud`
and `azp` (else `client_id`) in `Access::check`, after the signature and
before the token is kept. *Not defended*: a server told no issuer or
audience takes every token its keys sign (Firebase's sign every
project's); an issuer whose callers name the audience (Google, GitHub
Actions, Kubernetes) needs rules pinning `sub`; `typ` is not read.
[access.md](access.md#whom-a-token-is-for).

### Expiry

*Protects* the time a leaked token is good for. *Enforced* by
`Access::verify` (`exp`, `nbf`, `--jwt-max-age` and `--jwt-require-exp`,
fennec-server's flags), `refusal_code` telling `token_expired` alone, and
a stream ended at its token's `exp` (`sse::EXPIRED`), held in
milliseconds that saturate (`Access::scope`): until #677 an `exp` past
about 1.8e16 wrapped its multiplication by 1 000 and ended a stream early
in a release build, v0.1.11 to v0.2.0 (acceptance was decided apart, in
`f64`). Either time held as anything but a number refuses the token
(`Access::check`); up to 1.0.0-rc.1 it was no such claim, and an `nbf` said
as a text was not asked. *Not defended*: revocation; clock skew (no leeway
is given, `iat` is not read).
[access.md](access.md#expired-tokens).

### A token's signature

*Protects* the authenticity of every claim. *Against* a forger: `alg`
`none`, HS256 and RS256 confused, a `kid` naming no key, a signature of
the wrong length or out of range, a padding that is not PKCS#1's.
*Enforced* by `Access::check`, which takes the algorithm from the header
but only HS256, RS256 or ES256 and verifies each with a key of its own
kind (an HMAC key never an RSA token's), `read_jwks`, which takes `oct`
keys of 32 bytes, RSA keys of 2048 to 8192 bits (`RsaKey::new`,
counting from the modulus's top bit, an odd exponent from 3, of 64
bits at most) and P-256 keys on the curve, `RsaKey::verify_sha256`,
which builds
the whole encoded message and compares it rather than parsing the
padding, and `P256Key::verify_sha256`, which takes `R || S` with each in
`[1, n)`. A JWKS is a file fennec-server's `--jwt-keys` names, read again
where its time changed, at most once a second, and one that does not
parse read again as it changes or a minute later (`Access::look`; until
#677 a file read half-written was never read again under the same time,
so a key a rotation took out stayed taken, v0.1.7 to v0.2.0): the server
fetches no URL.
*Not defended*: other algorithms (refused); ES256's second signature
`(r, n - s)` and a token's other spellings (base64url's trailing bits
read as they come), neither a forgery, the server keeping verified tokens
by their text (open question 4); public-key arithmetic in variable time,
its inputs public. Wycheproof's RSA files stop at 4 096 bits; the keys'
two ends, 2048 and 8192 bits, are held to signatures OpenSSL made, and
2047 bits and 8200 refused. `RsaKey::new` counted the modulus in whole
bytes, 256 at the least, and so took keys of 2041 to 2047 bits, short
of RFC 7518's 2048 (section 3.3), v0.1.7 to v0.2.0; it counts bits
now, a stricter refusal -- a JWKS file holding such a key is refused
whole -- and before 1.0 a 0.x change, no break of the 1.x surfaces
([compatibility.md](compatibility.md#what-10-refuses-that-v020-took)).
[access.md](access.md#es256-and-the-algorithms-still-refused).

### Empty and short tokens

*Protects* the server's, the admin's and the replication tokens. *Against*
an unset variable read as a token of no length, one of raw bytes read as
none, and a short token guessed online past loopback. *Enforced* by
`fennec_abi::given` in the three binaries (`secret`: a variable set empty is
unset, one that is not text refused; `carried`: a token no request can send
refused), `Config::settled` (a library's empty token is none), and
`short_token`, refusing at the start a token shorter than `TOKEN_MIN` (32
bytes) where its listener binds past loopback. *Not defended*: any length on
loopback, warned of once through a proxy.
[access.md](access.md#empty-tokens), [access.md](access.md#short-tokens).

### Guessing a token

*Protects* the server's and the admin's tokens. *Against* an online
guesser and a timing side channel. *Enforced* by `crypto::ct_eq` in
`authenticate`, and the wait after each refusal (`audit::failed_as`:
100 ms doubling to 5 s, by address, an IPv6 one by its /64), which only a
token of its own kind taken clears: the counts keep a server's own tokens
apart from JSON Web Tokens (`audit::Kind`), and a good JWT clears only
the JWTs' (`audit::verified_jwt`) -- until #677 a scoped caller cleared
its count of guesses at the server's or admin token with its own JWT,
v0.1.7 to v0.2.0. *Not defended*: a token's length; a client with more
addresses than the table's 10 000; guesses in parallel up to
`--max-connections`; a request carrying a router's mark waits nothing at
the node (the router waits it by the client's address), and the mark is
one fixed value for each node, so whoever reads an `http://` hop can send
it, naming any client (`audit::router_mark`; SECURITY.md says so). The
comparison's time has no test of its own:
`tools/secret_eq_check.py` holds that every secret goes through `ct_eq`,
not that `ct_eq` keeps its time. [conventions.md](conventions.md#secrets-compared),
[http.md](http.md#audit).

### A server that asks for no token

*Protects* the rows of a server, a node or a router with no data token,
and a router's `/_shard/`. *Against* a page -- a cross-site `POST` needing
no preflight, or a DNS name rebound to 127.0.0.1 -- and a network peer
where it is bound past loopback. *Enforced* by `open_refusal` asking
`cors::foreign` of every request: a `Host` or `X-Forwarded-Host` neither
`localhost`, a name under `.localhost` nor an IP literal
(`cors::local_host`) is 403, and so is an `Origin` neither the server's
own, scheme and all, nor `--http-cors`'s; `exposed` refuses at the start
a listener past loopback with no token unless `--insecure` is given. A
router asks a tenant's request no token, the node does, and a client
names any `Host` it likes -- an IP literal passes `local_host`, this
machine's or not -- so a router listening past loopback forwards nothing
to a node asking no data token (`Router::open_node`: 403, counted in
`fennec_router_open_node_refusals_total`, and 503 where a node has not
said, one from before asked its `/_whoami`), and such a node refuses
what a router past loopback sends, told by its mark
(`audit::routed_past_loopback`; a router on loopback sends another), a
relaying router or the global entry, unless both run `--insecure`. Until
#677 (G14 F4) a token router past loopback opened such a node's every
tenant to any peer naming `Host: localhost`, v0.1.5 to v0.2.0. *Not
defended*: fennec-server's `--insecure`, `--http-cors '*'`, `/_health`
and an allowed preflight under any name, a body read to its ceiling
before the 403; a router on loopback behind a proxy or a tunnel on its
machine, whose clients are the network's (give its nodes a data token).
[http.md](http.md#open-servers).

### CORS

*Protects* which pages may send a request and read its answer. *Against*
a page of another origin, and a rebound page setting `Origin` or
`X-Forwarded-Host` as it likes. *Enforced* by `cors::allows` (a preflight
answered only for `--http-cors`'s origin), `cors::vouched` (the router
drops from a forward an `Origin` it answers for), `cors::is_cors_header`
(a node's CORS headers dropped for the router's own) and fennec-shard's
`forwarded_headers` (a client's `X-Forwarded-Host` replaced by the `Host`
it reached the router by). *Not defended*: `*` on the router vouches every
origin to an open node. [router.md](router.md#cors).

### The router's token and its nodes'

*Protects* `/_shard/` (tenants created, deleted, moved and failed over,
and the directory holding every node's admin token), a node's `/_admin/`
and the queries across tenants. *Against* an anonymous client, a
tenant-bound token, a holder of a node's data token. *Enforced* by
`Router::refused`, comparing fennec-shard's `--token` first in
`Router::admin`, the router sending a node its admin token from the
directory, and a node's `admin::carries`, with a query across tenants run
read-only (`admin_query`); and which tenants exist told to no caller the
router cannot vouch for: a tenant it does not place is a node's own
answer -- its 401, a hook's one 401 -- sent to a node's stand-in, to
anyone but the router's token, a relaying router or the global entry
naming its client (`Router::elsewhere`, `Router::vouches_for`). Until
#677 (G14 F4) a missing tenant was the router's 404, before any token,
v0.1.5 to v0.2.0, and one of another region a 503 naming it, from v0.1.11.
*Not defended*: the router judges no token on `/t/` (the node does); the
routers of a deployment share one `--token`, across its regions too, so a
taken router's reaches every region's `/_shard/`: one trust domain, rotated
together; a router without a token is an open server; a node dialed over `http://`
sees its admin token in the clear; a tenant the global directory homes in
this router's region and its own directory does not hold yet -- moving, or
being made -- is a 503 naming the region to anyone
(`crates/fennec-shard/src/region.rs:371`).
[router.md](router.md#queries-across-tenants).

### A tenant's hook secrets

*Protects* the secrets a tenant's webhooks are verified with. *Against* a
data token, another tenant, a file put in place under a running node
inheriting a set, and a crash or a downgrade leaving a set no binary
reads. *Enforced* by `tenant_hooks::Store`, binding each set to its file
and writing it for its owner alone, `Store::is_current` (an event against
a set no longer the tenant's is the one 401), `Store::set_aside` (a set
that does not read is renamed aside, never removed), and `hook-secrets`
answered to the admin token alone (`admin::handle`). *Not defended*: the
admin token reads every secret; secrets are plain on disk and in memory.
[named-statements.md](named-statements.md#where-the-secret-lives).

### A webhook's event

*Protects* the statements a hook runs with no token. *Against* a forger,
a replayer, and a timing probe of which check failed. *Enforced* by
`hooks::verified`: the headers each read once, one scheme, the signed
time within the hook's tolerance, the body within its ceiling, and two
HMAC-SHA-256s always (`crypto::HmacKey`) over the body to the widest
ceiling, each compared by `ct_eq`, before the body is parsed or a tenant
opened; `hook_of` holds a hook's `keep` past twice its tolerance, so a
replay inside the tolerance meets its key. *Not defended*: a GitHub event,
which carries no signed time, is taken again after its `keep` (7 days by
default); a short secret is warned of, never refused. The `SKEW_MS` term
of `keep`'s bound is not what decides today -- the 1-day floor is -- and
no test would fail without it. [named-statements.md](named-statements.md#verifying-an-event).

### A body's ceiling

*Protects* memory and a request's framing. *Against* a peer declaring a
huge body and a framing or a head read two ways (request smuggling, a
proxy's path rule read past). *Enforced* by
`body_ceiling` (the server's ceiling, past it only an import carrying the
admin token, judged from the head with the body unread), `read_head` (a
request line but three parts between single SPs, two `Host`s or an
HTTP/1.1 request's none, two `Authorization`s, `%2F` in a path: 400),
`chunked_framing` (a `Content-Length` beside `Transfer-Encoding` is 400)
and `read_onto` (a chunked body grows as its bytes come); the global
entry refuses `%2F` as the server does (`slashed`). *Not defended*:
any peer's body is read up to the ceiling before its token is judged, and
a node's admin is read up to the import ceiling.
[http.md](http.md#a-bodys-ceiling), [http.md](http.md#chunked-bodies).

### A slow client and the connection cap

*Protects* threads and connection slots. *Against* a slow-loris peer, a
client that never reads, a flood. *Enforced* by `conn::Paced` (a request
within `--header-timeout` and a second more for every `MIN_RATE` bytes
that came, else 408), the write timeout set on every connection, and
`accept::Slot::take` and `accept::no_thread` (503 past
`--max-connections` or where no thread can be made). *Not defended*: one
peer holding many connections, each within its bounds (the cap is not by
address); a reader slow within `--write-timeout`.
[http.md](http.md#slow-clients), [http.md](http.md#connections-without-a-thread).

### TLS served

*Protects* tokens and data in transit to fennec-server and fennec-shard.
*Enforced* by `conn::from_flags` (`--tls-cert` and `--tls-key` together or
neither) and `Conn::open` and `Conn::secured`, each handshake on its
connection's thread and bounded, a plain request a 400. *Not defended*:
TLS is off without the flags; no client certificates.
[http.md](http.md#tls).

### TLS dialed

*Protects* tokens and data the server and the shell send to a primary, a
node, an OTLP collector. *Against* a stand-in on the path. *Enforced* by
`dial::tls_of` (`https://` is TLS), `dial::secure` and fennec-tls's
`Client::dial_within` (the name checked, the handshake bounded, nothing
sent before), and `dial::trust_ca` (`--tls-ca` in place of Mozilla's
roots, never beside them). A PostgreSQL dial is bounded too, by
fennec-wire's `negotiate`: the lookup, the connect, the answer to its
`SSLRequest`, the handshake and the sign-in share one `connect_timeout`
([PostgreSQL dialed](#postgresql-dialed)). *Not defended*: an `http://`
address goes plain, and no CRL or OCSP answer is read, so a revoked
certificate is taken until it expires. [http.md](http.md#dialing-https).

### Idempotency keys

*Protects* a write's kept answer, which may hold its returned rows.
*Against* another scoped caller sending someone's key. *Enforced* by
`idempotent::key`, keeping a scoped caller's key under its authority --
16 bytes of a digest of its issuer, subject, tenant and role claims and
every claim a rule reads (`Scope::authority`) -- and refusing a token with
no `sub`, and `idempotent::answered` (the same key with another request
is 422). Until #677 a key was kept under `sub` alone, so a token of the
same subject from another issuer, or with fewer rights, was replayed a
richer one's answer, v0.1.7 to v0.2.0. *Not defended*: every caller on the server's token,
or on an open server, shares one owner; two tokens with the same values
of those claims share keys, as one caller.
[http.md](http.md#idempotency-keys).

### A scoped caller's rate

*Protects* the server's capacity from a scoped caller. *Enforced* by
`rate::admitted`, before anything runs, keyed by the database, the issuer
and the subject (`rate::keyed`). *Not defended*: the server's token is
never held; past the table's callers a new one goes unheld; tokens with
no subject share one count. [quotas.md](quotas.md#a-callers-request-rate).

### A scoped request's rows

*Protects* a core and a connection thread from one scoped request: an
unindexed scan, facets read pass after pass, a `match` of a word in
every row. *Enforced* by `fennec_core::engine::examined_at_most`, taken
as the token is verified (`fennec_http::examined`: `handle_for`, an MCP
tool call, a subscription's seed and each of its turns), charged where
a call's rows are (`examine`), refused 400 past it, a write put back; a
held write's runs share one budget (`examined_across`), each of its looks
held to its bound. *Not defended*: the server's token and an open server
are never held; a call's body is held to `--call-max-rows` instead; the
rows a `required` level below the first tests are uncharged; a request's
time is bounded by its rows, never by a clock.
[quotas.md](quotas.md#a-requests-rows).

### MCP's tools

*Protects* what `/query` protects, from an agent holding a token.
*Against* the agent itself, a page, a rebound name. *Enforced* by
`mcp::admit` (the origin asked before the token), reads through
`scoped()` (`tools::read_served`), `tools::write`, which takes `put`,
`set` and `del` alone and runs them as the token, and `mcp::admitted`,
counting a tool call by the token's issuer and subject in the database it
calls (the server's token by the address it calls from), where until
#677 one subject shared one count across every tenant of a node, v0.1.11
to v0.2.0. *Not
defended*: what the token may do, the agent may; tokens with no `sub`
share one count an issuer and database. [http.md](http.md#mcp).

### The studio page

*Protects* the token pasted into the studio, or the session an app hands
it, and the statements it writes. *Against* a script injected through a
row it shows, a page framing it, another origin, a value or a name
crafted to change a statement. *Enforced* by `Studio::new` writing its
CSP and `guarded` putting it, with framing and sniffing refused, on every
answer; the session taken for the page's own origin alone, frozen, never
stored; values sent as parameters and a typed `where` held inside its
parentheses (`statements.js`'s `enclosed` and `filter`). *Not defended*:
the page does what its token may. [http.md](http.md#studio).

### The desktop app's window

*Protects* the server token the app holds and the host the app runs on.
*Against* a page loaded in a window -- a saved remote server's, or
content injected into one. *Enforced* by `sessionPreload` (the session
defined only where `location.origin` is the server's), `holdTo` (a window
held to its origin), `newWindowPreload` (on Windows, every way a page
opens a window filtered) and `serverEnvironment` (the token in an
allowlisted environment, never on argv). *Not defended*: on Windows
WebView2 runs with web security off, so a page's cross-origin reads are
not blocked there; a server's own page gets that server's token.
[integrations.md](integrations.md#studio-desktop).

### A file's bytes

*Protects* the process opening a `.fennec` file, an image or a backup's
contents, and the data it then serves. *Against* a damaged or crafted
file. *Enforced* by `Rec::holds` (a record's CRC32C), `codec::MAX_DEPTH`
(64 levels, else `Error::Corrupt`), `codec::take` (a length checked
against what is left before it is read) and `Schema::decode` (a schema
read off the bytes held to the language's ranges). Fuzzed by the `image`
and `codec` targets. *Not defended*: records below the newest whole claim
are read unchecked by an open (`fennec verify` checks them all).
[storage.md](storage.md#file-format), [crates.md](crates.md#how-deep-a-value-nests).

### A sealed archive's bytes

*Protects* an archive's and a backup's confidentiality and integrity
where they are kept. *Against* whoever reads or writes that storage.
*Enforced* by sealed version 3: `seal::begin` writes a head naming what
the file is -- its role (a segment, an image, a history, a presence, a
backup), its archive's id, its tenant, a segment's first change, an
image's change and time -- and seals the file under a key of its own,
HChaCha20 of the file's id under a key HKDF-Expand makes of the key, so
the count of nonces one key draws is a file's; `Frames::aad` (a frame's
tag covers the tag of the frame before it -- the first frame's, the whole
head -- its place and whether it is the last), and each frame at most a
mebibyte; `seal::vouched_in`, `seal::open_frames` and `seal::open_whole`
(the head vouched for by the first frame, a later version refused by its
number, a whole file cut short refused); and `Archive::held` holding each
file a reader opens to its name and its archive -- a segment to the
change its name says, an image to its change and time, every file to the
archive's id and tenant, a role to the one it is read as -- with
`archive::entries` numbering the writes from there. Fixed in #677 (G14
F3): a segment renamed into a gap, and an image and a backup standing in
for each other, every release that seals, v0.1.7 to v0.2.0; a tenant's
directory or line copied over another's and `presence` and `began`
edited, v0.1.11 to v0.2.0; frames spliced across a cut, one key's
uncounted nonces and a batch's length cut to 32 bits, v0.1.7 to v0.2.0.
*Not defended*: a file cut at a frame's edge opens as the shorter one, as
a crash leaves it (the archive's order of changes notices it in all but
its last segment); an older copy of a file, an archive or a tenant's
line put back, a later file deleted, one backup in another's place; files
sealed by version 1 (0.1.7 to 0.2.0) or 2 (main before 1.0), which still
open and are bound to nothing of what they are -- a version 1 frame
splices across files -- read as the line's own before its first version 3
file. Not fuzzed. [replication.md](replication.md#sealed-archives).

### A primary's stream

*Protects* a replica's file and process, and its promotion. *Against* a
primary sending what it should not, or whoever stands in for one on an
`http://` path (the replica presents its token; the primary proves
nothing back but by TLS). *Enforced* by `Database::apply_records` (a
record's sum and its kind read before it lands, a kind it does not know
refused by name), `Database::land_applied` (each record whole in memory
before the sink takes it); the stream's framing, as a follower, `fennec
archive` and `fennec backup` read it: `kind_head` (a message's kind and
length read before any of its body, each kind held to what a primary
sends of it -- an image or a run of writes to 1 TiB, the rest to a few
bytes), `kind_body` (the body grown as its bytes come, never as
announced, a refused allocation an error in words), `decode` (a count of
writes held to the bytes its message holds, by checked arithmetic) and
`read_head` (the answer's head to 64 KiB); and `Follower::session_caught`
(a panic anywhere in a session said and the follower connecting again,
its `Ends` guard marking the thread ended however it ends, so a halt never
waits on a dead one). Fuzzed by the `stream` target, whose seeds hold a
count of writes past its message and a head with no end. *Not defended*:
the primary is trusted with the data; a peer's words in a log are cut and
escaped, never refused. No test holds a count of writes past its message,
a head past 64 KiB or a panic outside `apply` (the `stream` target's seeds
reach the first two); fixed in #678 (G14 F1), each in every release from
v0.1.5 to v0.2.0, and a panic outside `apply` unsaid in v0.2.0 (any panic
from v0.1.5 to v0.1.12). [replication.md](replication.md#replication).

### A replica's request

*Protects* every write and image of the file or of every tenant, the
primary's durable writes, and which copy is promoted. *Against* a peer
posing as a replica or an archiver. *Enforced* by `Replication::authorized`
(fennec-server's `--replication-token` compared by `ct_eq` first), on a
node `route_tenant` asking that token before a tenant's stream is looked
up, the node's stream (`node_stream::handle`), `History::continues` (a
follower's history judged before it is sent the writes after it), and
`handle_tenant`, which answers no `promote` on a tenant's path: a
tenant's copy is promoted by the node's admin alone
(`/_admin/tenants/<t>/promote`, behind the lease's fence). *Not
defended*: a token's holder reads everything and can ask for an image at
will, and promotes a single server's replica
(`/_replication/promote`); in a `--replicas` region every node and
archiver holds the same token. Until #678 (G14 F1) the token promoted a
tenant's copy past the lease's fence at `/t/<t>/_replication/promote`,
v0.1.5 to v0.2.0. It also reads `GET /_replication/digest` (a tenant's
`/t/<t>/_replication/digest`), what a replica compares itself with: each
collection's rows and a sum of their hashes, which the stream it reads
whole tells already -- it learns nothing new, and asks one walk at a time
of the primary ([replication.md](replication.md#a-replica-compares-itself)).
[replication.md](replication.md#replication).

### PostgreSQL dialed

*Protects* the PostgreSQL password, the importer's and the server's
memory and time, and the rows it mirrors. *Against* a hostile server, or
one standing in for it. *Enforced* by fennec-wire's `read_message` (a
message held to the protocol's length before it is allocated);
`Url::parse_in` (`sslmode=verify-full` the default for a host off this
machine, `prefer` on it, as libpq's everywhere; a `%` not followed by two
hex digits, a `?` and a wrong scheme refused without echoing the string);
`RequireAuth` (holding a password, the client signs in by SCRAM-SHA-256
alone unless `require_auth` says otherwise: a cleartext request, or an
`AuthenticationOk` before the exchange ends, refused); `Scram::last` (a
verifier of fewer than 4 096 iterations or more than 2^22, a server nonce
that does not extend the client's, an `m=` extension, each refused before
PBKDF2 runs), SCRAM-SHA-256-PLUS over TLS where offered
(`tls-server-end-point`), with `channel_binding=require`, and
`ServerFinal::verify` (the server's signature compared by `ct_eq`, an
`AuthenticationOk` in its place refused); `negotiate` (libpq's `sslmode`,
one byte read after the server's `S` so nothing it sent before the
handshake is read as sent over TLS, CVE-2021-23222's case; the dial, the
handshake and the sign-in held to `connect_timeout` together); `query()`
and a COPY line held to a bound; `peer_text` (a server's words escaped and
cut before a log or a terminal shows them, and over a connection no CA
checked an error's own text not shown); `ensure_copy` (`--follow`'s copy
made under no lock of the server's, a stop looked at as it waits); and a
keepalive's end confirmed only on a stream proven to be the server's (a
CA-checked TLS, a bound sign-in, or this machine). The `certificate` fuzz
target walks the certificate a channel binding hashes. Fixed in #677
(G14 F2a): the copy under the follower's write lock in every server that
follows (v0.1.5 to v0.2.0), the unbounded dial and answers, the password
answered in clear, `AuthenticationOk` taken with a password held, the
iteration count, nonce and `m=` unchecked and a server's words printed
raw (every release from v0.1.0; v0.2.0 brought TLS, `prefer` the default
everywhere and no channel binding), a keepalive's end confirmed on any
stream (v0.1.5 to v0.2.0), the parameter error echoing part of a password
(v0.2.0). *Not defended*: under `prefer`, `require`, `verify-ca` or
`disable` -- named in the string, or `prefer` on this machine -- a
stand-in gets the rows and can stop `fennec-server --follow`, which exits
on a message it cannot go on from, by design; under `require` it can take
the `-PLUS` offer out and relay the sign-in in plain text unless the
server takes TLS alone (`hostssl`) or the string says
`channel_binding=require`; on such a stream a forged `Commit`'s end is
confirmed as a keepalive's no longer is, so the slot skips every change
before it (`crates/fennec-import/src/follow.rs:796`, confirmed by
`settle`); a client holding no password takes any request; no SASLprep (a
password goes in as its UTF-8 bytes); PBKDF2's own time is held by its
2^22 ceiling, not by `connect_timeout`; the password in `--follow`'s
string is on the process's command line. The rest of the wire and
`pgoutput` is not fuzzed. [replication.md](replication.md#follow).

### A SQLite file

*Protects* the importer's process, and the rows as SQLite reads them.
*Against* a crafted file. *Enforced* by `Pager::payload` (a payload's
length held to the file's before it is allocated, its overflow chain
ending at its length), `Reached` (one bitmap for the b-tree's pages and
the overflow chains': each page reached once), `Walk::cells_apart` (a
leaf's cells refused where two share a byte or one lies outside the cell
area, before a row of the page is yielded, a payload read only as its
cell is) and `MIN_USABLE`; a file beside a hot rollback journal, its
link's target's too, refused; a VIRTUAL generated column, a comment in
`CREATE TABLE` and a `""` column read as SQLite reads them. Fuzzed by the
`sqlite` target, four 64 KiB pages a run. Fixed in #677 (G14 F2b): a leaf
of repeated cell pointers asking for gigabytes, overflow pages reached
again, columns shifted or misread and a hot journal ignored, every
release with the reader, v0.1.0 to v0.2.0. *Not defended*: an import
that stops halfway is not rolled back.
[crates.md](crates.md#a-sqlite-files-lengths).

### The browser module's memory

*Protects* the module's state in the page. *Against* the page's own
script calling its exports with handles and lengths, and an image read
back from storage. *Enforced* by `with_slot` (a handle looked up in the
module's table), `str_from` (text that is not UTF-8 read as lossy text),
`fennec_alloc` (a length past `isize::MAX` refused, a null) and `boxed`
(an answer the memory has no room for a null, which the glue reads as
that refusal: never a write at address 0, nor the abort it was),
`Database::load`
behind `fennec_load`; and in the glue, `lengthOf` (a length that is not a
whole number of bytes from 0 to 2 147 483 647 refused by name before the
module is handed it, which the room an image is given asks), the write
into the module refusing a null allocation, an address read unsigned, and `guarded` (after a trap, every
call on the module's databases throws, naming it). *Not defended*: the
page owns the module's linear memory -- a pointer and a length are taken
as the page gives them, the same trust domain. No test holds a handle the
module never gave, nor the glue's write's answer to an allocation the
page's memory refuses; `boxed`'s is held by
`an_answer_the_memory_has_no_room_for_is_a_null` and, a whole answer past a
capped memory, by `web/fennec.test.js`. Until #678 (G50) `loadParts` wrote past its
allocation for a length ToInt32 cut (`2**32 + 8`, `NaN`): v0.1.11 to
v0.2.0. [js-client.md](js-client.md#the-module-and-the-client).

### The native library and the sync

*Protects* the app's process and its replica. *Against* a caller's bad
handle or text, and the server a replica syncs with. *Enforced* by
`native` (a handle in a table, never reused), `call` (a panic caught at
the boundary), `text` (a null with a length, or text not UTF-8, refused
as misuse), the JNI binding's `array_len` (an answer no `byte[]` holds a
query error naming its length, never cut) and `guarded` (each JNI
function's own work under `catch_unwind`), the sync's `said` (a
server's wait held to its bound) and `ANSWER_MOST`: a replica reads 128
MiB of one answer at most, its stream's events in the core (`sse::Frames`,
the stream ended past it) and a request's answer or a refused stream's
body in each binding's transport, which the core holds to it again
(`Sync::response`, `Sync::opened`: no answer past it) -- read whole, a
broken or hostile server or a proxy's page grew one until the app ran out
of memory ([native-and-sync.md](native-and-sync.md#answers-held-to-a-figure)).
`jni.rs` is built for the tests too, so a plain `cargo test -p fennec-ffi`
runs its own. *Not defended*: a pointer's validity is the app's; the
transport is the binding's, held by its own tests to the figure. Until
#679 (G14 F6) an answer of 2 GiB or more went over as a negative length,
or cut, v0.1.8 to v0.2.0. [native-and-sync.md](native-and-sync.md#the-native-library),
[native-and-sync.md](native-and-sync.md#sync-core).

### A page's sealed persistence

*Protects* a page's data at rest in IndexedDB, where `persist` was given a
`cryptoKey`, and a replica's writes not yet sent. *Against* whoever reads
or edits the browser's storage without the key. *Enforced* by `seal`
(WebCrypto's AES-GCM, a random 12-byte IV a record) under `aad` (the name
it is stored under, the image's random generation, its place and, from
version 2, the tag of the record before it), `restoreNow` refusing a
sealed record without its key and a clear one with it, and the
replica's `loadPersist` (`FennecSync`'s) refusing to start a replica
whose store does not restore, never seeding over it. Fixed in #679 (G14 F6): chunks sealed again after
a cut opening spliced with those cut, v0.1.7 to v0.2.0; a replica given
the wrong key seeding over its store and the writes it held unsent, from
v0.1.0 (a wrong key from v0.1.7). *Not defended*: `openFile`'s file in
OPFS, never sealed; a store cut at a record's edge, which restores as the
page left it there, and an older store put back whole; until its next
`persist`, a store 0.2.0 sealed (version 1), whose chunks 0.2.0 sealed
after a cut still open among those cut; sizes and record names; a script
of the page's own origin, which holds the `CryptoKey` as the page does;
every record's IV is random under one key, where a repeat gives GHASH's
key away -- some 2^32 records, which no page reaches.
[js-client.md](js-client.md#persistence-in-the-page).

### FennecQL's text

*Protects* the server's stack and what a statement selects. *Against* any
client's text and parameters. *Enforced* by `Parser::deepen`,
`Parser::sink` and `MAX_EXPR_DEPTH` (a tree 512 levels deep however it is
made, a query error), `AndChain` where terms are joined after the parser
(the query string, `using`, a token's rules), a join's terms within the
room left under its `get` (`join::joined`), `Parser::int_in` (a
number a statement writes read as written or refused), and fennec-core's
`param_list` (an `in $n` list held to 100 000 values); values reach a
statement as parameters, never spliced. Fuzzed by the `fennecql`, `http`
and `json` targets, each tree of a `get`, `set`, `del` or `put` a text or
a routed request makes walked and held to the limit. *Not defended*:
costly work inside the limits.
[crates.md](crates.md#limits).

### Started as root

*Protects* root on the host or the container. *Against* a bug reached over
a connection, which would run as root, and a sidecar sharing the volume.
*Enforced* by `become_user` (groups, group and user set, then checked,
failing unless root cannot be taken back), `wanted` (only a root process
changes its user, fennec-server's `--user` refused otherwise) and
`hand_over` (the volume's own files handed over through descriptors,
before any file is opened, each opened through no link and with no wait
on a FIFO -- `O_NOFOLLOW` and `O_NONBLOCK` by each target's number, a
Unix whose number is not known failing to build -- and held to the inode
it found). *Not defended*: the user empty keeps root;
the drop itself has no test, since CI never runs as root -- the design
file's Docker run is its check. [integrations.md](integrations.md#the-images-user).

### An install

*Protects* the user's machine. *Against* a damaged or truncated download,
and whoever stands between a release and its installer. *Enforced* by
`install.sh`'s `main` and `install.ps1`'s `Get-FennecAsset`, each checking
the asset's sum before it is unpacked, and the Homebrew formula carrying a
sum for each URL (`tools/homebrew-formula.py`). *Not defended*: the sums
come from the same release, so a release replaced whole is not caught as
it installs -- its attestation catches it, verified by hand ([A release's
provenance](#a-releases-provenance)); the `.deb` and `.rpm` are not
signed, and no test holds either refusing a changed byte.
[integrations.md](integrations.md#install-channels).

### A release's provenance

*Protects* the release's assets, the image and the published packages.
*Against* a build step or an action running with a write token, a token
that publishes, and whoever replaces an asset and `SHA256SUMS` together.
*Enforced* by the release's building jobs running with `contents: read`
and a checkout keeping no token (`binaries` and its siblings), which
`tools/workflow_check.py` holds of every workflow (`check_text`: a job
that writes runs only what it lists, never a build, and a job naming no
`permissions:` is refused); `publish` attesting every file it attaches
(a SLSA provenance statement, `actions/attest-build-provenance`) before
it writes `SHA256SUMS`, and never replacing a published asset; `manifest`
attesting the image; RELEASING.md's `tools/release-verify.sh` verifying
each attestation against `release.yml` at the tag's ref (`verified`); and
npm's, PyPI's and NuGet's trusted publishing; a release's Linux and Mac
binaries, their symbols and its tarballs, and its Windows zips, the same
bytes rebuilt from the tag at any path under any `CARGO_HOME` on the
release's Ubuntu 24.04, Xcode or Visual Studio, so anyone can hold them to
`SHA256SUMS`, each built again on other runners and held to the release's
own before its draft and its image (`tools/reproducible.py`,
`reproducible.yml`, `release.yml`'s `reproduced`, CI's build job building
the release's two again from another checkout: [crates.md](crates.md#reproducible-builds)). *Not
defended*: an attestation names the workflow, the ref and the commit, not
that the source is what its reviewers read; the Windows symbols, the
image and the mobile libraries are not reproducible; the
installers check a sum, not an attestation, which is the user's to verify
(`gh attestation verify`); the binaries and the Windows zip are unsigned;
the desktop app's lines in `SHA256SUMS` are signed by nothing.
[integrations.md](integrations.md#provenance).

### Dependencies

*Protects* the build and the binaries from code from outside. *Enforced*
by `deps_check.py`'s `check` (only fennec-tls and fennec-bench name a
crate from outside, and no closed crate reaches one) and `check_tls`
(fennec-tls's tree pinned by name and version), and `audit.yml` reading
the packages' advisories (`osv_check.py`): weekly, on a change to a
manifest, and called by `release.yml` and `packages.yml`, whose jobs that
publish wait for it ([integrations.md](integrations.md#audit-of-the-published-packages-dependencies)).
*Not defended*: an advisory
with no fix, taken with an expiry; one published after a release went
out, until the weekly run; a version of a peer older than the newest its
range admits, which a user may still hold; an npm package's dev
dependencies, counted and failing nothing; rustls, ring and webpki-roots by
version, not by advisory. `deps_check.py` has no test of its own.
[crates.md](crates.md#zero-dependencies).

### Another local user

*Protects* the database, its secrets and its single writer. *Against*
another local user and a second process over one file. *Enforced* by
`lock::hold` (`<file>.lock` held by every writer, a second refused), and
on Linux and macOS every file the crates make its owner's alone, mode
`0600`, and every directory `0700`, whatever the umask, by the call that
makes it (`fs::private`, `fs::create_private`, `fs::create_like` -- a file
renamed over another keeping that one's mode -- and
`fs::create_dir_private`), a side file through no link at its name, and
an archive's records, a backup, an unseal, a compact's swap and a
replica's image held to their writer's handle before their rename
(`fs::still_named`); `tools/file_create_check.py`, in CI's fmt job, holds
every call that makes a file to those helpers. On Windows a secret's file
takes a DACL before a byte is written (`owner_only::restrict`). Fixed in
#678 (G14 F5): every release from v0.1.0 to v0.2.0 made its files with
the umask's mode, usually readable by every user, each from the release
that brought it (only `fennec key`'s file and 0.2.0's hook secrets were
`0600`). *Not defended*: a file 0.2.0 or before made, or one its
operator widened, keeps its mode; a user who may write the directory a
database is in, trusted as one who may replace the database: a restore
opens its `.restoring` again by name and renames it in after its
checkpoint, and other side files are renamed in by their name, unheld to
their writer's handle (a tenant's records, its hook secrets, a schedule's
hint, the shell's database rewrite:
`crates/fennec-http/src/tenants.rs:208`, `crates/fennec-http/src/tenant_hooks.rs:411`,
`crates/fennec-http/src/schedule/hint.rs:243`, `crates/fennec-cli/src/main.rs:963`);
on Windows a file takes its folder's access list; a lock is not kept
across a bind mount or a network file system; a user who may read
`<file>.lock` may hold a lock on it. [engine.md](engine.md#single-writer).

### Secrets kept out of logs

*Protects* tokens, hook secrets and a statement's literals. *Against*
whoever reads stderr, the audit log, the statements' counts or an OTLP
collector. *Enforced* by `audit::refusal` and `audit::hook_refused`,
naming the check that failed and never the value, and `statements::shape`,
writing a literal as `$n`. *Not defended*: a token on the command line is
in `ps`; `hook-secrets` answers the admin token with every secret; the
line of a hook's event refused, and of a scoped token's call that could not
run, holds the engine's words, which may name the value refused
([named-statements.md](named-statements.md)), the call's on one line and
cut past 1 000 characters. No
test holds that a refused token's value is never logged: the type of the
refusal's reason, a `&'static str`, does. [http.md](http.md#audit).

### The system's randomness

*Protects* keys, a seal's nonces and file ids, SCRAM's nonces. *Against* a
nonce used twice or one read off the clock, as a server at its file
descriptors' limit once did. *Enforced* by `crypto::system_random`
(`getrandom`, `getentropy`, `BCryptGenRandom`, with no descriptor;
`/dev/urandom`, which takes one, only where Linux's call is missing or
denied -- `ENOSYS`, `EPERM` -- or on another Unix; `None` where the
system or that file gives nothing, and the seal or the sign-in refused),
and `id_u64`, the only one that falls back to the clock, for ids alone.
No test holds `fill` answering nothing, nor the `/dev/urandom` fallback:
the tests' `without_randomness` answers `None` above it.
[replication.md](replication.md#sealed-archives).

### Secrets wiped from memory

*Protects* the keys and secrets a process keeps past the request that
brought them -- a sealing key and each file's key, an HS256 key, an HMAC
key's two states, a webhook's or a tenant hook's secret, the token a
follower shows its primary, a router's node tokens, SCRAM's salted
password and keys -- once it lets them go. *Against* whoever reads what the
process let go: a core dump or a page swapped out holding blocks freed
earlier, a block the allocator hands to other code, which a bug then
answers or reads past its end. The lesson is Rust's cryptocurrency wallets'
and validators': key material is wiped as its holder is dropped (the
`zeroize` crate's pattern), and written here, in the repository's own
code, as the rest of its cryptography is.

*Enforced* by `crypto::wipe`, the one wipe: a run of `u8`s, `u32`s, `u64`s
or `usize`s (`crypto::Word`, sealed: types every bit pattern of which is a
value) overwritten with zeros by `write_volatile`, a `u64` at a time where
the run is aligned to one and a word at a time at its ends, then
`compiler_fence(SeqCst)`. Volatile, because a plain store to a block about
to be freed, or to a value nothing reads again, is a dead store the
optimizer may drop: the first build of this (aarch64, rustc 1.99.1, the
release profile), `wipe` inlined into every drop, made an `HmacKey`'s drop
the free alone with plain stores, and with these its 28 stores of eight
bytes and then the free. Out of line as `wipe` and the drops are now
(*What it weighs*), a release build keeps plain stores too: a review made
them plain and found every store still in `Sha256`'s drop, `wipe` and
`HmacKey::new` (aarch64, LTO), as the first build had kept the loops a
sealing key's and a text's drop make -- a `memset` for the middle, bytes at
the ends. Nothing promises that of the next compiler, nor of what it
chooses to inline: the volatile stores are what holds it. The fence keeps none of them by itself: with
plain stores and the fence, the drop of a 32-byte key in a program of its
own was the free alone as well. Wiped through it:

- `Sha256`, every hash's state, whatever it hashed, as it drops: what it
  was fed may be a secret, and `buf` keeps a last block's bytes past
  `finish`. That holds `HmacKey`, whose two states are as good as its key
  (whoever has them MACs any message), its clones, the copies `mac` hashes
  on, PBKDF2's key, a router's `audit::EntryKey`, a webhook's two keys and
  its stand-in. `HmacKey::new` wipes the key's block and pads it made,
  `pbkdf2_sha256` its last round's MAC.
- `seal::Key` (the key and the one version 3 files' keys come from) and
  `seal::Frames` (a file's own key), as they drop, a clone's too; the text
  of a key file, the bytes decoded from it and `fennec key`'s random bytes
  before they are freed, the key's hex made in one text rather than a
  `format!` a byte, each a block freed with a byte of the key. That text,
  and the line `fennec key` writes from it, are freed as they were, the
  process ending a moment later.
- An HS256 key is an `HmacKey` (`access::KeyKind::Hmac`), its padded blocks
  hashed once, where the secret's bytes were held and a key made from them
  at every token's check: no copy of the secret is held, a JWKS read again
  lets the old keys go, and a check is a MAC of 10 250 instructions where
  it was 16 116 (`HmacKey::mac` against `hmac_sha256`, a JWT's head and
  body, aarch64). A JWKS file's text and the texts parsed from it, `k`
  among them, are wiped once its keys are read.
- `crypto::Secret`, a secret held as text, wiped as it drops, its clones
  too, its whole capacity (a text cut short in place keeps what it held
  past its length); `Debug` writes `Secret(..)`, no `Display` puts it in a
  log line, and two are compared by `ct_eq`. It holds a follower's token
  (`replication::Upstream`) and a server's replication token
  (`replication::Replication`: a tenant's is a copy of its node's, made at
  each open and let go as the tenant closes), a router's node admin tokens
  (`directory::Node`, whose derived `Debug` wrote the token before and whose
  `==` compared it byte by byte, the router's `Marked` and a fan-out's
  targets; the directory takes each out of the row it read rather than
  copying it, `node_of`), a tenant hook's secrets in the sets a node keeps,
  and the sidecar's text as it is read and written -- made in one block
  with room for all of it, its JSON (`exported`) too, since a `format!` or
  a text pushed to grows, each block it leaves freed with what it held.
  The JSON a node reads a set from -- a sidecar's, a hook's `PUT`'s,
  `hook-secrets`' install -- is held as `tenant_hooks::Parsed`, every text
  in it wiped as it is let go, however the read ends.
- The JWTs a server has verified, which it keeps by their text so as not
  to verify them again (`Access::verified`), each wiped as a shard of the
  cache is emptied (`access::forget`, a drain in place of `clear`): 444
  bytes of the server's code, where keying the map by `Secret` was 956.
- A webhook's secret file's bytes and the `whsec_` key decoded from them,
  the stand-in key's seed, base64's output where the text is refused
  half-way, and SCRAM's salted password, client and server keys (fennec-wire)
  once the exchange has its proof. base64 makes its output in a block with
  room for every byte, so that none is freed holding part of a key as it
  grows, and base64url decodes in its own alphabet, where it made two
  copies of the text in the standard one first.

No key type is `Copy`: each clone is a value of its own, wiped as it drops.

*Proved* by `crypto::tests::wipe_zeros_the_run_it_is_given_and_nothing_beside`,
every offset and length of a run; `seal::tests::frames_wipe_their_key_as_they_drop`,
a file's frames dropped in place and their key read back alone; and
`tests/wipe.rs`, a binary with an allocator of its own that
copies a block out as it is handed back, before the system frees it: the
one place a freed block may be read. Each case boxes a holder, or notes the
block of the text it holds, drops it and finds zeros there (a control block
nothing wipes comes back as it was), a server's replication token among
them (`a_replication_token_is_wiped_as_it_drops`); a holder that leaves a
byte of its block unwritten, as a file's frames do, is not one, since
reading that byte is itself undefined (Miri said so). The lib tests'
allocator (`crypto::freed`) searches every block of bytes let go instead,
each made zeroed so that every byte it reads was written, for what a path
leaves behind wherever it made it:
`tenant_hooks::tests::no_block_a_node_lets_go_holds_a_hooks_secret` finds
none holding a hook's secret across two `PUT`s, a set bound to its file
again, a node letting its sets go and a node's start reading them, where
the sidecar's `format!`, a plain text in `rebind`, the parsed JSON's texts
left as they were and `exported` grown each made it fail.
`directory::tests::a_nodes_token_is_moved_out_of_its_row` holds that a
node's token is the block the engine read it into, never a copy. That
holds that each holder wipes at all -- a `Drop` taken away, or a token
kept in a plain `String`, fails its case in any build.

Each wipe a function makes of a buffer of its own is held by a case that
fails with that wipe taken out, each wipe taken out in turn when the
cases were written (their pull request lists what failed). A block of bytes it
lets go is looked for by the secret it held: while a case of
`tests/wipe.rs` looks (`holding`), the binary's allocator searches every
block of bytes handed back, as `crypto::freed` does, for a key file's text
(`Key::from_file`), a JWKS file's text at its first read and as it is read
again, its `k` as parsed and as decoded (the file escapes `k`'s first
digit, so that the file's text and the parsed one are told apart), a
verified token's text as the cache lets it go (`access::forget`) and what
base64 had decoded of a text it refused half-way; `crypto::freed` searches
for a hook's secret file's bytes and its `whsec_` key decoded (`hook_of`),
the stand-in's seed and `Key::generate`'s bytes -- the two the system's
randomness makes, which a test build gives the test's own bytes for
(`crypto::given_randomness`), so that the key is known before it is made.
Each case looks for a secret no other case makes: a look counts every
block let go on any thread, the cases of a binary run at once, and a JWKS
case sharing its key with another found the file text the other let go as
its look ran, three times in seventeen runs.
A run on the stack -- `HmacKey::new`'s key block, two pads and digest,
PBKDF2's last round's MAC, `Key::from_hex`'s bytes, SCRAM's salted
password, client and server keys -- is no block any allocator takes back
(SCRAM's exchange, its three wipes taken out, let go 8 blocks of bytes of
32 or more, none holding a key, where the same look found a block that
held one), and no test may read a frame once its function returned: a test build
notes each such run right after its wipe (`crypto::left`, fennec-wire's
`tests::left`, a line under `#[cfg(test)]` -- fennec-http's `any(test, feature = "test-seams")`, for fennec-archive's tests -- beside each wipe, none in a
release), and the case holds the note to zeros. That holds that the wipe is
there and zeros the run it names, not that no copy of the run is left
elsewhere on the stack, which nothing holds (*Not defended*). What is read
and not tested is what no test inside the program can see. A test cannot
hold that the optimizer kept the stores: reading the block is what makes a
store before it live, so with plain stores every case passes in a release
build too, and out of line the machine code keeps plain stores as well
(above). The volatile stores are what holds it, read in the machine code
of the first, inlined build for an `HmacKey`, a `seal::Key` and a `Secret`
dropped from a box (`objdump -d` of a scratch example with the three drops
`#[no_mangle]`).
Miri interprets fennec-http's cases named `wipe` and fennec-archive's seal's three (`tools/miri.sh`): the
view of a run as `u64`s and the stores through it, the allocators' reads,
and every case of that crate above that reads no file; those that read
one -- a key file's, a JWKS file's -- are named without it, since Miri,
isolated, refuses a program the machine's files. fennec-wire's SCRAM case
is in none of the run's legs: the one `unsafe` its path reaches is
fennec-http's `wipe`, interpreted there at every offset and length, and the
rest of it -- the exchange's parsing, fennec-http's hashing, the note -- is
safe code: a leg of fennec-wire's own would interpret no `unsafe` the run
does not already.

*What it costs*, in instructions an op on aarch64 (`proc_pid_rusage`, the
median of 15 rounds, a release build against the same one with `wipe`
emptied): a 64-byte SHA-256 6 670 against 6 642, a MAC under a held key
10 250 against 10 201, `hmac_sha256` with its key made each time 16 381
against 16 116, PBKDF2 of 4 096 rounds, SCRAM's, 27 907 089 against
27 729 815 (0.64%), a 48-byte `Secret` made and dropped 457 against 405.
`wipe` is out of line and a hash's drop takes its body inlined
(`crypto::wiped`): inlined everywhere it was 1 664 bytes more of the
server's code; out of line everywhere, a hash's four calls added 111
instructions to the 64-byte one, 224 to the MAC and 3.5% to PBKDF2. A
request pays it where it hashes: a scoped read's tag (`content_tag`) and an
HS256 token's first check, whose key it no longer makes (5 866
instructions fewer: 10 250 against `hmac_sha256`'s 16 116 before); a token
checked once is found by its text after (`Access::verified`). End to end
against main, `make instr-compare EXAMPLE=rows MODES=scoped,token` (8
identities a build, 7 rounds, aarch64): a read under a scoped HS256
token, one of 1 000 subjects in turn, 30 516 instructions against 30 495
(+0.07%, inside 2 SE, ±146), and one under the server's token 24 946
against 24 904 (+0.17%, inside 2 SE, ±69): the allocator's draw, nothing
a request pays.

*What it weighs*: fennec-server's code 3 168 bytes more for x86-64 and the
stripped file 4 120 (`make size-report BASE=origin/main BIN=fennec-server
TARGET=x86_64-apple-darwin`), its code 4 160 more for aarch64 (whose
stripped file moves by 16 KiB pages). The drops of `Sha256`, `Secret`,
`seal::Key` and `seal::Frames` are calls wherever a value holding one is
dropped, and `wipe` one wherever a function wipes a buffer: inlined, the
first version of this grew the server's code by 12 864 bytes (aarch64).

*Not defended*:

- What a process holds for as long as it runs: `--http-token`,
  `--admin-token`, `--replication-token`, `--jwt-secret`, a router's
  `--token` and `--entry-token`, `fennec mcp`'s token and `--follow`'s
  connection string, its password among it, are held as their `Config`'s
  texts until the process exits, where a wipe on drop would hide nothing;
  the process's arguments and environment hold them too, the kernel's
  (`/proc/<pid>/cmdline` and `environ`), which `std::env::args` copies
  again, and none of those is ours to wipe. A copy made once beside one
  kept for the process's life -- `--jwt-secret-file`'s text read before
  it is trimmed -- is left as well: the live copy holds the same bytes.
- A request's own bytes: the head a client sent, its `Authorization`
  among them, the bodies of a hook's `PUT` and of `hook-secrets`' answer,
  the JSON a router reads a set's names from (`names_and_version`; a node
  wipes what it parses, above), and the heads the router, a follower and
  an archiver write to send a token on. They are in a connection's
  buffers, reused for its next request, and in the kernel's socket
  buffers; a wipe there would be a pass over every request's bytes on
  every request.
- A router's directory: its `nodes` collection keeps each node's admin
  token as a database keeps any document -- in its file, mapped, and in the
  engine's memory -- for as long as the router runs, a removed node's until
  a compaction rewrites the file; and the engine's own copies as it writes a
  node's row (`set_node`'s parameters among them) and reads rows back are
  freed as they were. fennec-core is beneath fennec-http and has no wipe; a
  token kept out of the directory would be one no standby router follows.
- The marks a router shows a node (`Marked`'s `past` and `local`, from
  `audit::router_marks`): HMACs of the node's admin token, by which a node
  believes the client a router names and, asking no token, answers only a
  request so marked. Each is an `Arc<str>` every request sending it shares,
  freed as it was once the last lets go; a mark reaches no `/_admin/`.
- The stack and the registers. A move is a copy that leaves the bytes it
  moved; ChaCha20's state holds the key's words for each block it makes,
  SHA-256's schedule a block's; the compiler places and copies such values
  where it likes, and a wipe of one place leaves the others -- the zeroize
  crate says the same of itself.
- A block the allocator moved: a `String` or `Vec` grown past its capacity
  is copied, its old block freed as it was (base64's output makes its room
  first for that reason).
- TLS. rustls wipes its own secrets as they drop, with the `zeroize` crate
  of the pinned tree (`tools/deps_check.py`'s `TLS_TREE`): a connection's
  AEAD keys (`AeadKey`), the key schedule's blocks (`OkmBlock`), HMAC tags,
  a key exchange's `SharedSecret`, TLS 1.2's master secret
  (`ConnectionSecrets`). ring does not: its ECDH says in its own comments
  that it does not meet the NSA's requirement to zeroize, and its key pairs
  and expanded keys are freed as they were. rustls-pki-types implements
  `Zeroize` for a private key's DER but no `Drop` calls it, and rustls's
  ring provider reads the DER by reference, so the `--tls-key` file's text
  fennec-tls reads and the DER it parses are freed as they were: fennec-tls
  is beneath fennec-http and cannot reach `crypto::wipe`, and naming the
  zeroize crate there would widen the TLS exception.
- The native library's sync token (`fennec_abi::sync`), which the app hands
  over as JSON from its own strings: fennec-abi reaches fennec-core alone,
  never fennec-http, and the app's copies are its language's. A page's
  `CryptoKey` is the browser's.

### An S3 store's answers

*Protects* the server's memory and time, the bucket's access key and
session token, and the archive's line a server keeps in a bucket (`--archive-to
s3://`). *Against* the store, or whoever stands in for it on a plain
`http://` path: what it answers, the XML it lists keys in, a redirect it
sends, and the credentials a container's endpoint hands over.
*Enforced* by fennec-bucket, which `fennec-server` has linked since the
archive's move to buckets (13 December), over fennec-http's reader of an
answer (`http/answer.rs`): `read_head` (an answer's head
held to 16 KiB and 100 fields, a length given twice unlike, or in two forms,
chunks named twice or in HTTP/1.0, a field's name no token, refused) and
`read_body` (a body by its length or its chunks, held to the
most the request takes, whatever the head announced; chunks framed as the
server reads a request's, their extensions and trailers 16 KiB together);
`fits` (a read cut off goes on only with the rest of the same object,
judged before a byte of it is taken), `Tries::renew` (a try starts a
read's patience again only where it moved it on by 64 KiB) and `quiet` (a connection kept
alive is taken again only where nothing was read past its answer and its
store said nothing since); `list_page`,
`uploads_page` and `error` (a key listed must lie inside the prefix
asked, after the key asked and in order, a page holds a bounded count of
them and the listing a bounded total; a page must say whether it is the
last, and one that is not where the next starts -- a page of uploads
both the key and the upload id; a key or an upload id listed holds no
control character, as a key the client writes holds none, and text no
character XML does not allow, raw or as a reference; an error is its code
and message alone, quoted and cut);
`scrubbed` (the secret and the token taken out of any text of the store's
before it reaches an error or a log line -- a refusal's, and a
completion's `2xx` that may carry an `<Error>`, of the pair its call
signed with as it comes, `scrub` in `Bucket::once`, and of the pairs held
where it is made an error -- `Secret` printing `Secret(..)` and
wiping itself); `signing_key` (SigV4 by hand over `crypto.rs`, about
600 lines in `src/sign.rs`, its steps' keys wiped as they drop) and
`container::parse` (a credentials endpoint's answer, 16 KiB at most, each
member said once), `Endpoint::from_env` (the endpoint's URL, plain HTTP
only to the agent's address, `localhost` or a loopback one, any other
HTTPS; `localhost`, the bucket's endpoint's too, dialed only at the
loopback addresses its lookup gives, `connect_within`, where it was taken
by its text alone until an outside review, 20 December 2026) and `read_token` (EKS Pod Identity's token file, read at every
fetch into a buffer wiped after, 16 KiB at most, a byte no header may
refused before anything is sent), `wire.rs`'s `REQUEST` and `PER_SECOND`
(every request bounded in time, however the store holds it open) and
`connect_within` (a connection within `CONNECT` as a whole, its lookup,
every address and its handshake together, a container's fetch within
`FETCH` so), and
`Pages` and `EMPTY_PAGES_MOST` (a listing's next pages, none named twice
-- a loop of them refused once a name comes back, by Brent's cycle
finding -- and those that hold nothing as many as the keys a listing
walks: a page holding keys moves past the last, an empty one moves past
delete markers at best, and a loop of them was walked for ever);
`Address::parse` (S3's
bucket names, a prefix of no empty part). The endpoint (`--s3-endpoint`,
`AWS_ENDPOINT_URL_S3`, `AWS_ENDPOINT_URL`) and the container's URL are the
operator's alone, set by flags and the environment, never by a request, a
tenant or a webhook, so the dial applies no address policy: a private address
is where MinIO and an on-premises store are reached, a link-local one the
container credentials' agent. A redirect is an answer, never followed, so a store cannot
send a signed request elsewhere. Fuzzed by `bucket_answer` (heads and
bodies), `bucket_xml` (every XML reader above) and `bucket_credentials`
(the container's answer) of `crates/fennec-fuzz`, and by `bucket_records`
and `bucket_names` as far as the store's keys and a fetched segment reach
the archive's reader ([replication.md](replication.md#an-archive-in-a-bucket)).
*Not defended*: nothing tests that a redirect is not followed, only the
client's code and its doc say so; the signer is held to 28 vectors of
`src/sigv4_vectors.txt` (24 of AWS's suite, every case S3 signs alike, and
S3's 4 worked examples), to a key of any character against SeaweedFS
(`tests/store.rs`, the weekly `s3-compat` job), and to the internal
review's second round (2026-12-19, [below](#an-outside-audit)), no outside
one; a pair the endpoint answers within five minutes of its expiry is
asked for again by every request until it answers a later one, each
fetch within its 5 s, and a `400 ExpiredToken` asks for no pair sooner
-- a session pair from the environment has none to ask for, and a
container's is refreshed by its `Expiration` on this machine's clock --
so a clock more than five minutes behind AWS's has a container's
requests refused until it reaches the refresh; S3's `409 OperationAborted`, a conflicting operation on
the bucket, is a refusal and not tried again, the client making no call
on a bucket's own settings that would meet one; EKS Pod Identity's token
file is not fuzzed, a file the kubelet writes on this machine and held
to a header's bytes, never parsed; a store naming a new page of nothing
for ever is refused only past 4 194 304 of them, each request within its
bound; an XML comment holding an element is read as that element -- the
store's own bytes, which it could as well write plainly; a listing of
uploads is held to its prefix, its size and the walk's bounds and not to
order -- each upload is judged by its key alone, under the root and an
older generation's, aborted by its id and never deleted, and AWS lists a
key's uploads in the order they began, which a check by id would refuse
-- so uploads listed out of order, or markers that go back, have the walk
list again within its bounds and abort an upload twice at worst, the
second answered 404 and taken as done, and what a store could hide that
way it could as well leave out; a store that answers truthfully
in form and falsely in content (an object's bytes other than those put, an
older object, a listing leaving a key out) is not detected apart from the
sums and seals of what the archive's own reader checks; a store cutting
every try of a read once it moved 64 KiB holds the read a try's bound and
a backoff for every 64 KiB of it, a try that moved less starting no
patience again; the server's
certificate check for an `https://` endpoint is fennec-http's dial's
(row 19) and no test here stands for it.
[crates.md](crates.md#the-bucket-client).

## For a reviewer

The scope package for an outside review of the code written by hand and
never reviewed from outside (the 1.0 plan's G14): what each file
implements and against which specification, what holds it today, which
fuzz target reaches it, and the questions to start from. Lines are `wc -l`
at the commit this was written against: the code before the file's test
module, then the whole file.

### What was written by hand

| Code | Lines | Implements | Specification | Vectors and known answers |
|---|---|---|---|---|
| `crates/fennec-http/src/crypto.rs` | 821 of 1 429 | SHA-256; HMAC-SHA-256 and `HmacKey`; PBKDF2-HMAC-SHA-256, one block; ChaCha20, HChaCha20, Poly1305 and their AEAD; base64 and base64url; `ct_eq`; the system's randomness; RS256 verification (`RsaKey`) | FIPS 180-4; RFC 2104, 4231; RFC 8018 section 5.2; RFC 8439; draft-irtf-cfrg-xchacha section 2.2; RFC 4648; RFC 8017 section 8.2.2, RFC 7518 section 3.3 | its test module (`sha256_vectors`, `hmac_rfc4231_all`, `pbkdf2_sha256_vectors`, `aead_rfc8439` and the appendix A tests, `hchacha20_draft_irtf_cfrg_xchacha`, `rsa_pkcs1_sha256_as_node_signs`, `rs256_at_each_end_of_the_keys_it_takes`: 2048 and 8192 bits and just past each, signatures OpenSSL made); `crates/fennec-http/tests/wycheproof.rs`, every case of Wycheproof's ChaCha20-Poly1305, HMAC-SHA-256, PBKDF2-HMAC-SHA-256 and RSA PKCS#1 v1.5 SHA-256 at 2048, 3072 and 4096 bits; `crates/fennec-bench/tests/crypto_ring.rs`, SHA-256, HMAC-SHA-256, PBKDF2, the AEAD and RS256 (2048 to 8192 bits) held to ring over seeded random inputs both ways, and HChaCha20, base64, base64url, `ct_eq` and the randomness to no other implementation; the `jwt` fuzz target's signatures (below) |
| `crates/fennec-http/src/crypto/p256.rs` | 485 of 646 | ES256 verification: P-256's field and scalars in Montgomery form, Jacobian points, Shamir's trick | FIPS 186-5 section 6.4.2; SEC 1 section 4.1.4; RFC 7518 section 3.4 | `crates/fennec-http/tests/es256.rs`: Wycheproof's P1363 file (262 cases), RFC 7515 A.3, tokens node:crypto signed; the curve's identities in the file's tests; `crates/fennec-bench/tests/crypto_ring.rs`, ring's signatures and each changed |
| `crates/fennec-http/src/crypto/unix.rs`, `windows.rs` | 76 and 42 of 76 and 62 | the system's randomness | getrandom(2), getentropy(3), BCryptGenRandom | `random_is_not_constant`, `no_randomness_refuses_nonces_and_names_ids`, `randomness_needs_no_descriptor` |
| `crates/fennec-archive/src/seal.rs` | 799 of 1 544 | sealed files, version 3: the head naming what the file is (its role, archive, change, time and tenant), a key a file (HChaCha20 of its id under a key HKDF-Expand makes of the key), frames chained by their tags, each bound to its place and whether it is the last; versions 1 and 2 opened | RFC 8439's AEAD; draft-irtf-cfrg-xchacha's HChaCha20; RFC 5869's HKDF-Expand; the framing is ours | its test module (18 tests, `the_file_keys_key_is_hkdf_expand` against RFC 5869's cases and `a_file_key_is_the_one_another_reader_makes` against a vector computed apart from this code among them); `crates/fennec-bench/tests/crypto_ring.rs`, HKDF-Expand's first block held to ring's; `crates/fennec-archive/tests/archive.rs`, `node_archive.rs`; the `sealed` fuzz target |
| `crates/fennec-bucket/src/sign.rs`, `answer.rs`, `xml.rs`, `container.rs`; `crates/fennec-http/src/http/answer.rs` | 610, 350, 668 and 959 of the crate's 7 130, the tests of each inside them (`src/sign.rs`'s first 324 lines before its test module); the reader of an answer `answer.rs` held until it moved to fennec-http, 454 of 652 (21 December 2026) | the S3 client `fennec-server` links: SigV4 request signing over `crypto.rs`; an answer's head and body read as bounded, as strictly as the server reads a request; ListObjectsV2, multipart and error XML read by hand; a container's credentials endpoint's JSON | AWS Signature Version 4's documentation; RFC 9110 and 9112 for heads and chunks; S3's XML API; the ECS task role's credentials answer | `the_signer_meets_aws_vectors` against `src/sigv4_vectors.txt`; `a_head_past_its_bounds_or_ambiguous_is_refused`; `tests/hostile.rs`; `tests/secrets.rs`; `tests/container.rs`; `tests/retries.rs` for the time bound; read by the review's second round, 19 December 2026 ([below](#an-outside-audit)) |
| `crates/fennec-wire/src/client.rs` | 2 453 of 3 246; SCRAM, `require_auth` and channel binding about 500, `sslmode` and TLS about 370 | the client half of SCRAM-SHA-256 and SCRAM-SHA-256-PLUS (`tls-server-end-point`); libpq's `sslmode`, `require_auth` and `channel_binding`; the protocol's framing | RFC 5802, RFC 7677, RFC 5929 section 4; PostgreSQL's protocol 3.0 | `scram_rfc7677_exchange`, held to RFC 7677's messages byte for byte; `scram_iterations_are_held_to_their_range`; `crates/fennec-wire/tests/client.rs`, `tls.rs`; the `certificate` fuzz target |
| `crates/fennec-tls/src/lib.rs` | 1 151 of 2 088 | rustls's use: a server's certificate and key, a client's roots and name check, a record read in parts at a pace | RFC 8446, through rustls | `crates/fennec-http/tests/tls.rs`, `dials.rs`; `crates/fennec-wire/tests/tls.rs` |
| `crates/fennec-http/src/access.rs`, `access/fields.rs` | 4 428 of 6 056, and 938 | bearer and JSON Web Tokens: a token's header, signature and claims (about 700 lines from `Access` to `Access::check`), JWKS files, policies and their rules, field lists | RFC 7515, 7517, 7518, 7519 | `crates/fennec-http/tests/access.rs`, `fields.rs`, `providers.rs`, `claim_values.rs`, `rules_first.rs`, `es256.rs`; the file's tests; the `jwt` fuzz target |
| `crates/fennec-http/src/hooks.rs`, `tenant_hooks.rs` | 1 605 of 2 355, and 1 110 | a webhook's verification: Stripe's, GitHub's, Standard Webhooks' and Svix's schemes; a tenant's secrets | the Standard Webhooks specification; Stripe's and GitHub's documented schemes | `each_scheme_verifies_its_senders_example` (each sender's own example); `crates/fennec-server/tests/hooks.rs`; `crates/fennec-http/tests/tenant_hooks.rs` |
| `crates/fennec-http/src/cors.rs` and `open_refusal` | 290 of 437, and 20 | the open server's guard: `Host` and `Origin`, CORS | RFC 6454; RFC 6761 section 6.3; the Fetch standard's CORS | `crates/fennec-http/tests/open_servers.rs`; `crates/fennec-shard/tests/cors.rs`; the file's tests |
| `web/fennec.js`'s `seal`, `unseal`, `aad`, `persist` and `restore` | about 200 of 4 387 | a page's image and chunks sealed with a `CryptoKey`, version 2: each record's tag covering the tag of the record before it | WebCrypto's AES-GCM, NIST SP 800-38D | `web/fennec.persist.test.js`, `web/fennec.sync.test.js` |

The cryptography is 2 223 lines of code (3 757 with its tests); with the
PostgreSQL client, the use of TLS, the tokens, the webhooks, the guard and
the page's sealing, about 14 400, of which the tokens' policies and field
lists are some 4 600 a review of the cryptography and the sign-in can
leave for last. Of it fuzz targets reach fennec-tls's walk of a
PostgreSQL server's certificate (`certificate`), a bearer token's check and
a JWKS file's keys (`jwt`: HS256's MAC, RS256's and ES256's verification
of the bytes it is handed, under fixed keys and under keys it reads), and
a sealed file's framing (`sealed`: its frames opened with
ChaCha20-Poly1305 under a fixed key).

### The fuzzing it has

The twenty targets of `crates/fennec-fuzz` (`make fuzz` lists them) run
under AddressSanitizer a fixed count of runs on every pull request
(`fuzz-smoke`: `http` 120 000, `json` 70 000, `fennecql` 180 000, `codec`
60 000, `image` 35 000, `sqlite` 45 000, `certificate` 300 000, `stream`
90 000, `tail` 60 000, `times` 120 000, `tz` 200 000, `collate` 200 000,
`bucket_answer` 200 000, `bucket_xml` 130 000, `bucket_records` 180 000,
`bucket_names` 250 000, `bucket_credentials` 200 000, `jwt` 130 000,
`sealed` 200 000, `sync_stream` 20 000)
and half an hour each a week and on until 10 million runs (`fuzz.yml`);
[conventions.md](conventions.md#fuzzing) has how. `certificate` walks the
certificate a PostgreSQL server shows to the hash its channel binding
takes, and `stream` reads a primary's answer as a replica, an archiver
and a backup read it; `tail` and `times` a reopened primary's walk of its
file and the times file beside it, `tz` and `collate` the zone table
and the collation chunks a page hands the browser module, and
`bucket_answer` and `bucket_xml` a store's answers and XML as the S3 client
reads them ([crates.md](crates.md#the-bucket-client)), and
`bucket_records` and `bucket_names` a line in a bucket's records and keys
and a segment fetched from it held to its range, its seal opened
([replication.md](replication.md#an-archive-in-a-bucket)), which `fennec-server` links, and
`bucket_credentials` the answer of a container's credentials endpoint.
`jwt` checks a token as every request's is checked -- as text, as a
header and claims it signs with an HS256 secret so the claims and the
policy they bind are reached, as parts and a signature as bytes -- under
an HS256 secret and the RS256 and ES256 keys of `tests/es256/tokens.txt`,
twice, the second found among those verified, and reads a JWKS file's
text with a token checked against its keys (`Access::from_jwks_text`): a
token taken names no `crit`, and is taken again with the same claims.
`sealed` opens a file under a fixed key with every reader of the seal --
`is_sealed`, `cut_in_head`, `bound_in`, `vouched_in`, `open_whole`,
`open_appended`, `open_appended_to`, versions 1 to 3 -- each held to the
others, a file cut at its frames' end opening the same and going on as an
archiver goes on; its seeds are files sealed once and kept
(`crates/fennec-fuzz/seeds/sealed/`). The archive's records inside a
segment are `bucket_records`' (`read::checked`). `sync_stream` starts a
replica's sync over a database in memory, answers its schemas as the
server does and opens its stream, then feeds the input as the stream's
bytes, whole or the first 64 pieces a few at a time: `sse::Frames`, each event's JSON read
(`members`, `skip`) and applied as a seed, its parts, a change or an
error; or, its first byte past 0xFB, the input is the schemas' answer or
a stream's refusal (401, 429, 503), the core's other readers of the
server's words (`Sync::response`, `Sync::opened`, `said`). An event past
128 MiB (`Frames::past`) is past its inputs' 64 KiB: the core's
`an_event_is_held_to_the_figure` and the scenario file hold it. Ten minutes of each
under ASan on an M1 when they came (1.0's hardening): `jwt` 2 622 494
runs, 5 266 edges, `sealed` 5 029 142 runs, 1 791 edges, no finding.
None reaches a webhook's headers, the SCRAM exchange or the rest of the
PostgreSQL wire and `pgoutput`: SECURITY.md lists them as not fuzzed. The `json` target
reaches the parser a token's claims and a JWKS file are read with, and
the `http` target the request a guard is asked of, not the guard. The
`unsafe` code of the crates an app's or a page's pointers reach --
fennec-ffi, fennec-abi, fennec-core -- runs its tests under
AddressSanitizer in CI's `sanitize` job, and every `unsafe` block says
why it is sound ([conventions.md](conventions.md#sanitizers)). What of it
calls nothing outside Rust -- the lanes, the kernels' calls, the arenas,
the buffers a page hands fennec-wasm's exports and an app the C ABI -- is
interpreted by Miri in CI's `miri` job, for x86-64 and for aarch64; the
mapping, the lock and every system call are not, and
[conventions.md](conventions.md#miri) lists each module's sites with what
reaches them (the plan's G50).

### Open questions

Ranked: the first three are where a mistake would cost the most and where
reading did not settle it.

1. **Nonces under long-lived keys.** Answered for archives by #677 (G14
   F3): a version 3 file seals under a key of its own, HChaCha20 of its
   random id under a key HKDF-Expand makes of the operator's key (the
   XChaCha20 construction), its frames' nonces still random, so the
   frames one nonce space covers are a file's -- a segment of 64 MB, an
   image -- not every frame a key ever sealed. Still so: the file ids are
   128 random bits under one key, and a page's `persist` draws a random
   IV for every record under one AES-GCM key, where a repeat gives away
   GHASH's key (some 2^32 records, which no page reaches). Is either
   owed more?
2. **Truncation and rollback.** Since #677 and #679 frames and a page's
   records are chained, so a run sealed again after a cut no longer
   splices with what was cut, and a file is held to its name, archive and
   tenant. What stays, by design and in SECURITY.md: `seal::open_appended`
   opens a segment cut at any frame's edge, as a crash leaves one, and a
   page's store cut at a record's edge restores as it stood; an older
   file, archive, line or store put back opens as what it was, and so does
   a line with a later file deleted -- a tenant's `presence` gone, the
   tenant restores as never gone. Would an archive's manifest, signed
   apart, or the last frame's count be worth its cost, or is a bucket that
   keeps versions the answer?
3. **SCRAM's downgrades, and a stream not proven.** Answered by #677 (G14
   F2a): holding a password the client signs in by SCRAM alone, libpq
   16's `require_auth` rule (an `AuthenticationOk` before the exchange
   ends, and a cleartext request, refused unless the string says so),
   offers `SCRAM-SHA-256-PLUS` over TLS, takes 4 096 iterations at the
   least, and dials `verify-full` by default off this machine. What
   stays: under `prefer`, `require`, `verify-ca` or `disable` a stand-in
   still gets the rows, can stop the follower, and under `require`
   relays the sign-in unless `hostssl` or `channel_binding=require` keeps
   it out; on such a stream a forged `Commit`'s end is confirmed to the
   real server's slot (`crates/fennec-import/src/follow.rs:796`). Should
   `--follow` refuse a mode short of `verify-full` off this machine, and
   hold a `Commit`'s end on a stream not proven as it holds a
   keepalive's?
4. **ECDSA malleability and a token's spellings.** `(r, n - s)` verifies
   as `(r, s)` does (JWS does not ask for low S), and `b64url_decode`
   takes non-canonical trailing bits, so a token has several spellings. A
   server keeps verified tokens by their text (`Access::verified`, a
   `HashMap` looked up by the token, so compared with a guess by `==`):
   the internal review found no security decision keyed on that text and
   the lookup not exploitable (SipHash under a random key, a 7-bit tag,
   `memcmp` in words), but a reviewer should look again.
5. **RSA PKCS#1 v1.5's strictness.** `RsaKey::verify_sha256` builds the
   whole encoded message, its `DigestInfo` with NULL parameters, and
   compares it, never parsing the padding -- so the form without
   parameters is refused (Wycheproof's `MissingNull` case, on purpose).
   The key: 2048 to 8192 bits, counted from the modulus's top bit (in
   whole bytes until v0.2.0, which took 2041), an odd exponent of at
   most 64 bits from 3, `R^2 mod n` by doubling;
   Montgomery multiplication (CIOS) over 32 to 128 limbs. Wycheproof's
   files reach 4 096 bits; both ends, and just past each, are held to
   signatures OpenSSL made (`rs256_at_each_end_of_the_keys_it_takes`).
6. **Constant time.** Claimed only for comparisons of secrets (`ct_eq`, a
   loop through `black_box`, best effort; a length is no secret here).
   ChaCha20 and Poly1305 (26-bit limbs) have no table and no branch on a
   secret; HMAC's key setup branches on the key's length alone. A secret
   read through `b64_decode` (a webhook's `whsec_` secret, at the start)
   meets a branch for each character's class. RSA and P-256 work on
   public values. A bearer token is looked up among those verified by a
   hash map (question 4). Is there a comparison or a table lookup on a
   secret left?
7. **The JWT's header.** `alg` must be HS256, RS256 or ES256 and the key's
   kind must match; `kid` only narrows the keys tried (a token naming none
   is tried against all); a header naming `crit` is refused whatever it
   lists, an empty list too, since 1.0's hardening: RFC 7515 section
   4.1.11 has a token naming an extension its reader does not know
   refused, and this server knows none ([access.md](access.md#a-header-naming-crit));
   `typ` is not read, so an ID token and an access token from one
   issuer are told apart by `aud` alone.
8. **The clock.** `exp` and `nbf` are compared with no leeway and `iat` is
   not read; a server whose clock runs late takes an expired token for as
   long as it is late. An `exp` past about 1.8e16, which overflowed a
   multiplication by 1 000 and ended a stream early, saturates since #677
   (`Access::scope`).
9. **JWKS fetching and caching.** None: a JWKS is a file, read again where
   its time changed, at most once a second, the old keys kept where the
   new file does not read, and since #677 a file that does not parse read
   again as it changes or a minute later (`Access::look`), where one read
   half-written was never read again under the same time. A rotation
   written within the file system's time resolution, or by a tool keeping
   the time, is still missed until the next change. Keys a server
   verified a token with are dropped from its cache at a reload.
10. **A webhook's replay window.** A Stripe or Standard Webhooks event is
    taken within the hook's tolerance (1 s to 1 h), its key kept past
    twice that; a GitHub event, which signs no time, is answered by its
    body's digest for `keep` (7 days by default) and taken again after.
11. **PBKDF2's count and SCRAM's nonce.** A server's iteration count is
    held to 4 096 to 2^22 (from 1 until #677); the client's nonce is 24
    random bytes; the server's must extend it, strictly longer, where it
    was asked only to begin with it. `pbkdf2_sha256` computes one block,
    all SCRAM needs; a password goes in as its UTF-8 bytes, with no
    SASLprep.

## An outside audit

**Decided: fennecdb 1.0 ships without a paid outside audit and does not
wait for one.** It is alpha today, with no budget set aside for an audit,
and the plan's exit for this item (G14) takes either a published review
with its high and critical findings fixed, or this decision written in
SECURITY.md; it is the second, in SECURITY.md's own words: "No outside
audit has been made of this code, and 1.0 does not wait for one".

What stands in for it before 1.0: a review independent of the code's
author over the scope [above](#what-was-written-by-hand), starting from
the [open questions](#open-questions), every finding it makes fixed with
a regression test in the crate it is in. The vectors (the plan's G6), the
fuzz targets (G5) and this threat model (G2) are what it is handed.

It was made on 2026-11-15, before `fennec-bucket` (added 13 December), which a
second round read on 2026-12-19 (below). It was made by four reviewers reading the code alone, each
an area: the primitives and sealed files (A), the tokens at the HTTP edge
and the router (B), the PostgreSQL client, the importer and the SQLite
reader (C), and replication's streams, an archive's restore, the sync and
both C ABIs (D). Five of its findings were medium -- a sealed file bound
to nothing of what it is (A), an open node behind a token router open to
the network (B), fennec-server's `--follow` copying under its write lock
and a stand-in poisoning the slot under the default `sslmode` (C), a
tenant's copy promoted past the lease's fence (D) -- the rest low or
hardening. Each fixed one was fixed with a test that fails without it, in
#677 (F2a, F2b, F3, F4), #678 (F1, F5, and the page's lengths in G50) and
#679 (F6); every row above names the fix, its test and the releases that
had the bug, and corrects what the reviewers found the row had wrong.
What it left open is in its row's *Not defended* or "no test", with its
place in the code where it is one.

Its second round, on 2026-12-19, read `fennec-bucket` the same way, by a
reviewer other than its author: SigV4's canonical request -- the path
encoded once and never normalized, the query sorted by its encoded names
then values, the headers, the payload's hash, the date and the scope's
day, the session token -- held to AWS's suite as botocore carries it,
which gained the nine cases it lacked (`src/sigv4_vectors.txt` says
which, and why the rest do not apply to S3), and a key of any character
signed against SeaweedFS's own verifier; the container's credentials (the
hosts a URL may name over plain HTTP, the token, the refresh, a hostile
answer, no secret in an error or a log line); and the readers of a
store's answers (entities, CDATA, comments, a body cut short or past its
bound, a listing cut short naming no next, S3's error codes and their
retry, a `200` carrying an `<Error>`). Four findings, each fixed with a
test that fails without it, in one pull request: EKS Pod Identity's token
file never read, so its agent was asked without its `Authorization`
(`read_token`, low: a fetch refused, nothing leaked); S3's `400
RequestTimeout` failing the call it should send again (`judge`, low);
pages of nothing each naming another walked for ever (`Pages`, low: the
store's to cause, a hang where a refusal was owed); a character
reference read past a sign, `&#+65;` as `A` (`xml::unescape`, low). A
reading of those fixes by another reviewer found three things more, each
mended in the same pull request: the suite's `get-special-character`, a
`$` in a path, left out of the vectors though S3 signs it alike; the
first bound on pages of nothing, a thousand in a row, which would refuse
an honest versioned bucket's run of delete markers -- the bucket the
docs advise, an archive's prune growing the run at each prune -- now a
page named twice refused at once (Brent's cycle finding) and pages of
nothing held to as many as the keys, an honest run of three thousand
walked in its test; and what the round left said only in the pull
request, now in the row. What it left is in the row's *Not defended*;
v0.2.0 had none of the crate.

What keeps the door open: this section and the scope package are kept
current with the code -- a file of the scope growing or a primitive added
updates the table, whose boundaries the check holds to the tree -- so that
an audit can be commissioned from a firm, or funding applied for (OSTIF,
Alpha-Omega), whenever the owner chooses, with nothing to rebuild first.
SECURITY.md's sentences are held by its check: the promise is "no outside
audit has been made", and a sentence saying the code was audited is
refused while none was.
