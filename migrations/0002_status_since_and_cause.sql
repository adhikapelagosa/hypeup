-- When the monitor's current status (up / down / pending / paused) began.
ALTER TABLE monitors ADD COLUMN status_changed_at INTEGER;
UPDATE monitors SET status_changed_at = COALESCE(last_checked_at, created_at);

-- Short root-cause code for an incident:
-- 'T/O' timeout, 'DNS' name lookup failed, 'REF' connection refused,
-- 'SSL' TLS/certificate error, 'CON' other connection error,
-- 'RDR' too many redirects, or the HTTP status code (e.g. '500').
ALTER TABLE incidents ADD COLUMN cause TEXT;
UPDATE incidents SET cause = CASE
    WHEN reason LIKE 'Timeout%' THEN 'T/O'
    WHEN reason LIKE 'HTTP %' THEN substr(reason, 6, 3)
    WHEN reason LIKE 'Too many redirects%' THEN 'RDR'
    WHEN lower(reason) LIKE '%no such host%'
      OR lower(reason) LIKE '%dns%'
      OR lower(reason) LIKE '%lookup%'
      OR lower(reason) LIKE '%name or service not known%' THEN 'DNS'
    WHEN lower(reason) LIKE '%refused%' THEN 'REF'
    WHEN lower(reason) LIKE '%certificate%'
      OR lower(reason) LIKE '%tls%'
      OR lower(reason) LIKE '%ssl%' THEN 'SSL'
    ELSE 'CON'
END;

CREATE INDEX idx_incidents_started ON incidents(started_at);
