# Adopting osf: the applications

An adopter needs two forge identities: a builder and a verifier. They are ordinary GitHub Apps. osf does not require an app that the osf project owns, and nothing in the workflows hard-codes an app ID.

## Suggested model

Each adopting organization owns both apps.

- Create the builder app in the adopter's organization. Give it contents and pull-request write, plus issue write and workflow write only when its jobs need them. Install it on the repositories the factory changes.
- Create the verifier app in the same organization. Give it contents read, pull-request write and metadata read. Install it on the repositories whose pull requests it reviews.
- Store the verifier app ID in `OSF_REVIEW_VERIFIER_APP_ID` and its private key in `OSF_REVIEW_VERIFIER_APP_PRIVATE_KEY`. Use organization-level values when several repositories share the same verifier. Repository-level values override them.
- Supply the builder's token at run time. The platform job that starts a sandbox mints it from the builder app. A local agent receives an installation token.

The osf project's own apps are reference implementations. An adopter may use them, but then the adopter relies on another organization to mint its tokens and cannot rotate the key itself.

## Installations are not keys

Installing an app grants it an installation on the selected repositories. The installer does not receive the app's private key. GitHub lets only the app owner generate or revoke that key. A workflow that must mint an installation token therefore needs one of:

1. An app the adopter owns.
2. A token service that the app owner runs.
3. The owner's key, treated as a shared secret with the owner.

A shared owner key couples every adopter to one key and defeats per-organization rotation. Prefer an app the adopter owns.

## Rotation

An app may have several private keys at once. Add a new key, update the secret, verify the workflow, then delete the old key. The app ID does not change when a key rotates.
