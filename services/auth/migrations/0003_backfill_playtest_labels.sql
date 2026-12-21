UPDATE identities
SET label = subject
WHERE provider = 'playtest' AND (label IS NULL OR label = '');
