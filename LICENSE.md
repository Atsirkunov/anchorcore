# AnchorCore License v1.1 (source-available)

Copyright (c) 2026 Tsirkunov Holding OÜ (Registry code 17541585, Estonia).

This software is source-available: you may read and fork the code, but your
right to *use* it depends on the edition below. If you need terms not covered
here, contact the licensor at alex@anchorcore.dev.

## 1. Definitions

- **Personal Use** means use by a single individual for their own private
  purposes — not on behalf of, for the benefit of, or together with any
  company, organisation, team, or group, and not to provide a service to
  others.
- **Commercial Use** means any use that is not Personal Use, including use by
  or for a company or team, self-hosting for multiple users, and offering the
  software (or answers, search, or API access produced by it) to others,
  whether for a fee or not.

## 2. Personal edition — free for Personal Use

The Personal edition (the downloadable macOS / Windows / Linux app) is free
for Personal Use. You may download, install, run, copy, modify, and privately
fork the software for Personal Use, and share unmodified copies, as long as
this license file and all copyright notices stay included.

### 2.1 30-Day Work Evaluation

An individual may evaluate the Personal desktop edition on company or work
repositories, documents, and trackers for up to **30 calendar days** at no
charge to decide whether AnchorCore fits their workflow. Continued Commercial
Use after 30 calendar days requires purchasing a **Pro Solo** license (single
individual using the desktop app commercially at work) or a **Team** license
(shared / self-hosted Team edition).

## 3. Pro Solo & Team / Commercial Use — paid license required

Commercial Use (outside the 30-day work evaluation in Section 2.1) requires a
separate paid license from the licensor:

- **Pro Solo** licenses a single individual to use the desktop edition for
  Commercial Use at work. The desktop binary remains offline and key-free.
- **Team (Self-Hosted)** licenses running the Team (Docker / self-hosted)
  edition for a team, verified offline with an Ed25519-signed license key.
  Paid annual Team licenses include **perpetual fallback**: once the
  1-year updates and support window (`maintenance_until`) ends, the software
  keeps running indefinitely in `Lapsed` mode without phone-home or lockout.
- **Team Evaluation / Trial Keys** are time-limited offline keys (marked
  `"trial": "true"`) issued for evaluation only. Unlike paid Team licenses,
  trial keys do not carry perpetual fallback and expire on their
  `maintenance_until` date.

You may not remove, circumvent, or defeat the Team edition license check.

## 4. General conditions

- Keep all copyright, license, and attribution notices intact.
- This license grants no trademark rights. Do not use the name "AnchorCore",
  or any confusingly similar name, for a modified or redistributed version
  without written permission (forks: please rename yours).

## 5. No warranty; liability

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE, AND NONINFRINGEMENT. IN NO EVENT SHALL THE
LICENSOR BE LIABLE FOR ANY CLAIM, DAMAGES, OR OTHER LIABILITY, WHETHER IN AN
ACTION OF CONTRACT, TORT, OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION
WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## 6. Termination

Your rights under this license end automatically if you violate it. Sections 4
and 5 survive termination.
