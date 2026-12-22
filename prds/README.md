# Contacts PRDs

Product requirements for Contacts. They were moved here from the [platform repository](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/README.md) on 2026-12-22; their earlier history is there.

## Open

- [0055 Direct Contacts migration](Todo/0055-contacts-provider-migration.md)
- [0069 Contacts: settings levels](Todo/0069-contacts-settings-levels.md)

## Done

- [0005-2 Contacts CardDAV controlled-development increment](Done/0005-2-contacts-carddav.md)
- [0005-3 Contacts CardDAV protocol conformance](Done/0005-3-contacts-carddav-protocol-conformance.md)
- [0017 Named Contacts address-book sharing](Done/0017-contacts-address-book-sharing.md)

## Conventions

- `Todo/` holds open PRDs and `Done/` holds closed ones. A PRD moves to `Done/` when its implementation is complete and its CI verification passes.
- Numbers are shared by all FuzzyPeanut repositories. Take the next free one from the [platform index](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/README.md), which also holds the execution order, and add an entry there.
- PRDs that concern the platform or several applications stay in the platform repository.
- PRDs written before the move name files by their platform path. `components/contacts-starter/` there is the root of this repository.

Increment 1 and the shared context are in [PRD 0005](https://github.com/fuzzypeanut/fuzzypeanut/blob/main/prds/Done/0005-conformance-plugin.md) in the platform repository, because Contacts was also the platform's conformance plugin.
