-- The key of the refresh in progress is saved beside its token before anything is sent, so a
-- lost reply is replayed by Accounts instead of ending the sign-in as token reuse.
ALTER TABLE account_sessions ADD COLUMN refresh_key text, ADD COLUMN refresh_started_at timestamptz;

-- Renames until now left recipients and delivery webhooks under the old id. In a namespace that is
-- its account's own UUID, every such name was the owner's; the newest webhook is the one in use.
UPDATE notifications n
SET recipients = (SELECT jsonb_agg(DISTINCT CASE WHEN entry LIKE '@%' THEN '@' || o.actor ELSE entry END)
                  FROM jsonb_array_elements_text(n.recipients) entry)
FROM account_owners o
WHERE o.namespace = n.org AND o.namespace = o.uuid::text
  AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(n.recipients) entry
              WHERE entry LIKE '@%' AND entry <> '@' || o.actor);
UPDATE webhooks w SET actor = o.actor
FROM account_owners o
WHERE o.namespace = w.org AND o.namespace = o.uuid::text AND w.actor <> o.actor
  AND NOT EXISTS (SELECT 1 FROM webhooks x WHERE x.org = w.org AND x.id <> w.id
                  AND (x.actor = o.actor OR (x.created_at, x.id) > (w.created_at, w.id) AND x.actor IS NOT NULL));
