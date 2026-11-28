# Recog review profile

Read the relevant contract in `CLAUDE.md` or the current decision in `docs/adr/`
from the checkout under review. Use the consequence for the person recording
the meeting to set severity. These are typical cases.

- **Critical** — speech silently disappears, audio or text lands in another
  meeting, or private meeting or employer data reaches an unintended recipient.
- **Major** — previously reliable speech attribution becomes wrong, the
  recorder appears healthy after a fatal failure, or an upgrade breaks
  recording on macOS or Linux. For a performance regression, identify what
  changed in memory use or latency and what the measurements establish.
- **Documentation** — review changes to maintainer instructions, plans and
  review criteria. Rate an error in a prompt, service template or agent
  instruction by what its consumer would do. Ordinary prose errors are
  usually minor. Completed plans describe the implementation at the time.

For a missing test, name the regression that would pass the existing suite
and what the proposed assertion would catch. A regression outside the
examples above can warrant a finding on the same evidence.

Reviewers use the round's quality reports to locate code worth inspecting.
Treat metrics as unverified if a report is missing, failed or came from a
different revision, or its provenance is unclear (`docs/quality.md`).
Verifiers receive the finding and the project profile without the round's
context directory. Ground the verdict in the changed behavior or contract
the code shows. A score increase alone does not establish a defect.
