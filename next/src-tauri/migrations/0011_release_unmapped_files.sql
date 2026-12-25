-- 'manual' on a file without a show now means the user took it off one, and
-- scans leave it alone. Rows from before that carry it for other reasons (an
-- ignored file, a removed show), so let scans match them again.
UPDATE file_index SET mapping_source = 'automatic'
WHERE anime_id IS NULL AND mapping_source = 'manual';
