# P1 first-stage safety

Implement the approved first-stage plan: protect legacy remote source replacement, fail closed on unknown and missing sources and remote tombstones; make complete and partial scan finalization atomic, epoch-fenced and error-propagating. Preserve unrelated dirty work; no production data, devices, commit or release. Acceptance requires isolated fault and race tests, documented NOT_RUN items and independent review.
