-- One webhook still to be sent one event: here until it is accepted or given up, so a restart
-- loses none. Safe to run again: going back to an older server means deleting this migration's row.
CREATE TABLE IF NOT EXISTS deliveries (
  id bigserial PRIMARY KEY,
  event bigint NOT NULL REFERENCES notification_events (id) ON DELETE CASCADE,
  webhook uuid NOT NULL REFERENCES webhooks (id) ON DELETE CASCADE,
  attempts int NOT NULL DEFAULT 0,
  due_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS deliveries_due ON deliveries (webhook, due_at);
CREATE INDEX IF NOT EXISTS deliveries_event ON deliveries (event);
