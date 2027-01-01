-- The harder database the assistant is asked of (scripts/eval/ask.py --hard
-- makes it once): a subscription business as real ones are kept. Over a
-- hundred tables in nine schemas, codes for words, rows that don't count,
-- money in cents and in three currencies, old copies beside the true ones,
-- and joins that count twice. The same rows every time: no random(), no now().
CREATE SCHEMA crm; CREATE SCHEMA billing; CREATE SCHEMA product; CREATE SCHEMA support;
CREATE SCHEMA hr; CREATE SCHEMA ops; CREATE SCHEMA marketing; CREATE SCHEMA legacy; CREATE SCHEMA staging;

CREATE TABLE hr.team (id int PRIMARY KEY, name text NOT NULL, department text NOT NULL);
CREATE TABLE hr.employee (
  id int PRIMARY KEY, full_name text NOT NULL, team_id int NOT NULL REFERENCES hr.team,
  manager_id int REFERENCES hr.employee, hired_on date NOT NULL, left_on date, salary_cents int NOT NULL);
COMMENT ON COLUMN hr.employee.left_on IS 'Empty while they work here';

CREATE TABLE crm.account (
  id int PRIMARY KEY, name text NOT NULL, parent_id int REFERENCES crm.account,
  segment smallint NOT NULL, country char(2) NOT NULL, owner_id int REFERENCES hr.employee,
  is_test boolean NOT NULL, created_at timestamptz NOT NULL, deleted_at timestamptz);
COMMENT ON TABLE crm.account IS 'Our customers, a company each. Test accounts (is_test) and deleted ones (deleted_at set) never count as customers';
COMMENT ON COLUMN crm.account.segment IS '1: self-serve, 2: mid-market, 3: enterprise';
CREATE TABLE crm.contact (id int PRIMARY KEY, account_id int NOT NULL REFERENCES crm.account, email text NOT NULL, role text NOT NULL);
CREATE TABLE crm.opportunity (
  id int PRIMARY KEY, account_id int NOT NULL REFERENCES crm.account, rep_id int NOT NULL REFERENCES hr.employee,
  stage text NOT NULL, amount_cents bigint NOT NULL, opened_on date NOT NULL, closed_on date);
COMMENT ON COLUMN crm.opportunity.stage IS 'lead, qualified, proposal, won or lost';
CREATE TABLE crm.stage_change (
  id int PRIMARY KEY, opportunity_id int NOT NULL REFERENCES crm.opportunity, to_stage text NOT NULL, at timestamptz NOT NULL);
COMMENT ON TABLE crm.stage_change IS 'Every stage an opportunity reached, in order: a won one has been lead, qualified and proposal first';

CREATE TABLE billing.plan (id int PRIMARY KEY, code text NOT NULL, name text NOT NULL, price_cents int NOT NULL, every text NOT NULL);
COMMENT ON COLUMN billing.plan.price_cents IS 'For each seat, for each period (every: month or year)';
CREATE TABLE billing.subscription (
  id int PRIMARY KEY, account_id int NOT NULL REFERENCES crm.account, plan_id int NOT NULL REFERENCES billing.plan,
  seats int NOT NULL, started_on date NOT NULL, ended_on date);
COMMENT ON COLUMN billing.subscription.ended_on IS 'The last day it ran; empty while it goes on';
CREATE TABLE billing.invoice (
  id int PRIMARY KEY, account_id int NOT NULL REFERENCES crm.account, number text NOT NULL,
  issued_on date NOT NULL, due_on date NOT NULL, paid_on date, total_cents bigint NOT NULL,
  currency char(3) NOT NULL, st smallint NOT NULL);
COMMENT ON COLUMN billing.invoice.st IS '0: draft, 1: open, 2: paid, 3: void, 4: written off. Drafts and void ones were never billed';
COMMENT ON COLUMN billing.invoice.total_cents IS 'In the invoice''s own currency';
CREATE TABLE billing.invoice_line (
  id int PRIMARY KEY, invoice_id int NOT NULL REFERENCES billing.invoice, kind text NOT NULL, amount_cents bigint NOT NULL);
COMMENT ON COLUMN billing.invoice_line.kind IS 'seats, usage, credit (below zero) or tax';
CREATE TABLE billing.payment (
  id int PRIMARY KEY, invoice_id int NOT NULL REFERENCES billing.invoice, amount_cents bigint NOT NULL,
  method text NOT NULL, received_at timestamptz NOT NULL, failed boolean NOT NULL);
CREATE TABLE billing.refund (id int PRIMARY KEY, payment_id int NOT NULL REFERENCES billing.payment, amount_cents bigint NOT NULL, at timestamptz NOT NULL);
CREATE TABLE billing.fx_rate (month date NOT NULL, currency char(3) NOT NULL, to_usd numeric(10,4) NOT NULL, PRIMARY KEY (month, currency));
COMMENT ON TABLE billing.fx_rate IS 'What one unit of a currency was worth in US dollars, a rate for each month (its first day)';

CREATE TABLE product.app_user (
  id int PRIMARY KEY, account_id int NOT NULL REFERENCES crm.account, email text NOT NULL, st char(1) NOT NULL,
  created_at timestamptz NOT NULL, last_seen_at timestamptz);
COMMENT ON COLUMN product.app_user.st IS 'a: active, s: suspended, i: invited and never signed in';
CREATE TABLE product.event (id int PRIMARY KEY, user_id int NOT NULL REFERENCES product.app_user, name text NOT NULL, at timestamptz NOT NULL);
COMMENT ON COLUMN product.event.name IS 'login, report_viewed, report_exported, invite_sent or api_call';
CREATE TABLE product.feature (id int PRIMARY KEY, key text NOT NULL);
CREATE TABLE product.account_feature (account_id int REFERENCES crm.account, feature_id int REFERENCES product.feature, PRIMARY KEY (account_id, feature_id));

CREATE TABLE support.ticket (
  id int PRIMARY KEY, account_id int NOT NULL REFERENCES crm.account, user_id int REFERENCES product.app_user,
  agent_id int REFERENCES hr.employee, priority smallint NOT NULL, opened_at timestamptz NOT NULL,
  first_reply_at timestamptz, closed_at timestamptz, csat smallint NOT NULL);
COMMENT ON COLUMN support.ticket.priority IS '1: urgent, 2: high, 3: normal, 4: low';
COMMENT ON COLUMN support.ticket.csat IS 'How happy they were, 1 to 5; 0 where nobody answered';
CREATE TABLE support.tag (id int PRIMARY KEY, name text NOT NULL);
CREATE TABLE support.ticket_tag (ticket_id int REFERENCES support.ticket, tag_id int REFERENCES support.tag, PRIMARY KEY (ticket_id, tag_id));

CREATE TABLE ops.service (id int PRIMARY KEY, name text NOT NULL);
CREATE TABLE ops.deploy (id int PRIMARY KEY, service_id int NOT NULL REFERENCES ops.service, at timestamptz NOT NULL, rolled_back boolean NOT NULL);
CREATE TABLE ops.incident (id int PRIMARY KEY, service_id int NOT NULL REFERENCES ops.service, severity smallint NOT NULL, began_at timestamptz NOT NULL, ended_at timestamptz);
COMMENT ON COLUMN ops.incident.severity IS '1 is the worst, 3 the mildest';

CREATE TABLE marketing.campaign (id int PRIMARY KEY, name text NOT NULL, channel text NOT NULL, spend_cents bigint NOT NULL, starts_on date NOT NULL);
CREATE TABLE marketing.touch (id int PRIMARY KEY, campaign_id int NOT NULL REFERENCES marketing.campaign, account_id int NOT NULL REFERENCES crm.account, at timestamptz NOT NULL);
COMMENT ON TABLE marketing.touch IS 'A time an account met a campaign; most met several';

-- Old copies, and what was brought in once: names like the true ones.
CREATE TABLE legacy.customers (cust_no int PRIMARY KEY, company text, country text, status text, signup text);
COMMENT ON TABLE legacy.customers IS 'The old system''s, until 2024; not kept up';
CREATE TABLE legacy.invoices (inv_no int PRIMARY KEY, cust_no int, amount numeric, inv_date text, paid text);
COMMENT ON TABLE legacy.invoices IS 'The old system''s, until 2024; not kept up';
CREATE TABLE staging.invoice_import (id int, account_id int, total text, issued text, loaded_at timestamptz);
CREATE TABLE staging.account_dedupe (id int, name text, keep_id int);

-- Scattered as chance would, and the same each time: a number below `most`.
CREATE FUNCTION pg_temp.any(n bigint, salt text, most int) RETURNS int LANGUAGE sql IMMUTABLE AS
$$ SELECT ('x' || substr(md5(n || salt), 1, 7))::bit(28)::int % most $$;

INSERT INTO hr.team SELECT n, (ARRAY['Sales North','Sales South','Support','Platform','Product','Marketing','Finance','People'])[n],
  (ARRAY['Sales','Sales','Customer','Engineering','Engineering','Marketing','Back office','Back office'])[n] FROM generate_series(1,8) n;
INSERT INTO hr.employee SELECT n, 'Employee ' || n, 1 + n * 5 % 8, CASE WHEN n > 8 THEN 1 + n % 8 END,
  date '2019-01-07' + n * 17, CASE WHEN n % 7 = 0 AND n > 8 THEN date '2025-02-01' + n * 3 END, 4200000 + n * 7919 % 90 * 100000
FROM generate_series(1,160) n;
INSERT INTO crm.account SELECT n, 'Account ' || n, CASE WHEN n % 10 = 3 THEN n - 2 END,
  CASE WHEN n % 9 = 0 THEN 3 WHEN n % 3 = 1 THEN 2 ELSE 1 END, (ARRAY['US','GB','DE','FR','US','IN','NL','US','DE','CA'])[1 + n * 7 % 10],
  CASE WHEN n % 4 <> 0 THEN 1 + n % 40 END, n % 23 = 0, timestamptz '2024-01-03 09:00+00' + n * interval '20 hours',
  CASE WHEN n % 17 = 0 THEN timestamptz '2025-06-01 00:00+00' + n * interval '8 hours' END
FROM generate_series(1,1200) n;
INSERT INTO crm.contact SELECT n, 1 + pg_temp.any(n, 'contact', 1200), 'p' || n || '@example.com', (ARRAY['buyer','admin','finance'])[1 + n % 3] FROM generate_series(1,3000) n;
INSERT INTO crm.opportunity SELECT n, 1 + pg_temp.any(n, 'deal', 1200), 1 + pg_temp.any(n, 'rep', 40), (ARRAY['won','lost','lead','won','qualified','lost','proposal','lost','won','lead'])[1 + pg_temp.any(n, 'stage', 10)],
  (50 + n * 7919 % 4000) * 1000, date '2025-01-02' + pg_temp.any(n, 'opened', 700), NULL FROM generate_series(1,2400) n;
UPDATE crm.opportunity SET closed_on = least(opened_on + 15 + pg_temp.any(id, 'closed', 70), date '2026-12-30') WHERE stage IN ('won','lost');
INSERT INTO crm.stage_change
SELECT row_number() OVER (ORDER BY o.id, s.step), o.id, s.name, o.opened_on + s.step * interval '5 days'
FROM crm.opportunity o JOIN (VALUES (0,'lead'),(1,'qualified'),(2,'proposal'),(3,'won'),(3,'lost')) s(step, name)
  ON s.name = o.stage OR s.step < CASE o.stage WHEN 'lead' THEN 0 WHEN 'qualified' THEN 1 WHEN 'proposal' THEN 2 WHEN 'won' THEN 3 ELSE 1 + pg_temp.any(o.id, 'lost', 3) END AND s.step < 3;

INSERT INTO billing.plan VALUES (1,'free','Free',0,'month'),(2,'team_m','Team',1500,'month'),(3,'team_y','Team, yearly',14400,'year'),
  (4,'biz_m','Business',3500,'month'),(5,'biz_y','Business, yearly',33600,'year'),(6,'ent_y','Enterprise',60000,'year');
INSERT INTO billing.subscription SELECT n, 1 + pg_temp.any(n, 'sub', 1200), 1 + pg_temp.any(n, 'plan', 6), 1 + pg_temp.any(n, 'seats', 60), date '2024-03-01' + pg_temp.any(n, 'began', 1000),
  NULL FROM generate_series(1,1500) n;
UPDATE billing.subscription SET ended_on = least(started_on + 60 + pg_temp.any(id, 'ended', 400), date '2026-12-31') WHERE id % 3 = 0;
INSERT INTO billing.fx_rate SELECT m::date, c, CASE c WHEN 'USD' THEN 1 WHEN 'EUR' THEN 1.05 + extract(month FROM m) * 0.01 ELSE 1.24 + extract(month FROM m) * 0.01 END
FROM generate_series(timestamp '2025-01-01', timestamp '2026-12-01', interval '1 month') m CROSS JOIN unnest(ARRAY['USD','EUR','GBP']) c;
INSERT INTO billing.invoice
SELECT n, a.id, 'INV-' || lpad(n::text, 6, '0'), d, d + 30,
  CASE WHEN st = 2 THEN d + 3 + pg_temp.any(n, 'paid', 45) END, 0, CASE WHEN a.country IN ('DE','FR','NL') THEN 'EUR' WHEN a.country = 'GB' THEN 'GBP' ELSE 'USD' END, st
FROM (SELECT n, 1 + pg_temp.any(n, 'billed', 1200) AS account, date '2025-01-01' + pg_temp.any(n, 'issued', 725) AS d, (ARRAY[2,2,2,1,2,3,2,2,0,2,4,2,2])[1 + pg_temp.any(n, 'st', 13)] AS st FROM generate_series(1,9000) n) x
JOIN crm.account a ON a.id = x.account;
INSERT INTO billing.invoice_line
SELECT row_number() OVER (ORDER BY i.id, k.kind), i.id, k.kind,
  CASE k.kind WHEN 'seats' THEN 5000 + i.id * 7919 % 90000 WHEN 'usage' THEN 1000 + i.id * 31 % 20000 WHEN 'credit' THEN -(500 + i.id % 1500) ELSE 800 + i.id % 4000 END
FROM billing.invoice i CROSS JOIN (VALUES ('seats'),('usage'),('credit'),('tax')) k(kind)
WHERE k.kind = 'seats' OR (k.kind = 'usage' AND i.id % 2 = 0) OR (k.kind = 'credit' AND i.id % 5 = 0) OR (k.kind = 'tax' AND i.id % 3 <> 0);
UPDATE billing.invoice i SET total_cents = l.sum FROM (SELECT invoice_id, sum(amount_cents) FROM billing.invoice_line GROUP BY 1) l WHERE l.invoice_id = i.id;
-- A paid invoice was paid in one or two parts, and some first failed.
INSERT INTO billing.payment
SELECT row_number() OVER (ORDER BY i.id, p), i.id,
  CASE WHEN p = 0 THEN i.total_cents WHEN i.id % 4 = 0 THEN i.total_cents / 2 + CASE WHEN p = 2 THEN i.total_cents % 2 ELSE 0 END ELSE i.total_cents END,
  (ARRAY['card','transfer','card','debit'])[1 + i.id % 4], (i.paid_on - (2 - p)) + time '10:00', p = 0
FROM billing.invoice i CROSS JOIN generate_series(0,2) p
WHERE i.st = 2 AND ((p = 0 AND i.id % 6 = 0) OR p = 1 OR (p = 2 AND i.id % 4 = 0));
INSERT INTO billing.refund SELECT row_number() OVER (ORDER BY id), id, amount_cents / 2, received_at + interval '9 days' FROM billing.payment WHERE NOT failed AND id % 19 = 0;

INSERT INTO product.app_user SELECT n, 1 + pg_temp.any(n, 'user', 1200), 'u' || n || '@example.com', CASE WHEN n % 8 = 0 THEN 'i' WHEN n % 15 = 0 THEN 's' ELSE 'a' END,
  timestamptz '2024-06-01 08:00+00' + n * interval '2 hours', CASE WHEN n % 8 <> 0 THEN timestamptz '2026-12-31 20:00+00' - (n * 37 % 400) * interval '1 day' END
FROM generate_series(1,8000) n;
INSERT INTO product.event
SELECT n, u, (ARRAY['login','login','report_viewed','login','report_exported','report_viewed','api_call','login','invite_sent','report_viewed'])[1 + pg_temp.any(n, 'did', 10)],
  timestamptz '2026-07-01 00:00+00' + pg_temp.any(n, 'when', 15897600) * interval '1 second'
FROM (SELECT n, 1 + pg_temp.any(n, 'who', 8000) AS u FROM generate_series(1,160000) n) x WHERE u % 8 <> 0;
INSERT INTO product.feature SELECT n, (ARRAY['sso','audit_log','api','exports','sandbox','custom_roles'])[n] FROM generate_series(1,6) n;
INSERT INTO product.account_feature SELECT a, f FROM generate_series(1,1200) a CROSS JOIN generate_series(1,6) f WHERE pg_temp.any(a * 10 + f, 'has', 7) < 3;

INSERT INTO support.ticket
SELECT n, 1 + pg_temp.any(n, 'ticket', 900), 1 + pg_temp.any(n, 'by', 8000), CASE WHEN n % 12 <> 0 THEN 1 + pg_temp.any(n, 'agent', 160) END, (ARRAY[3,2,4,3,1,3,4,2])[1 + pg_temp.any(n, 'priority', 8)], o,
  CASE WHEN n % 12 <> 0 THEN o + (5 + pg_temp.any(n, 'reply', 2000)) * interval '1 minute' END,
  CASE WHEN n % 12 <> 0 AND n % 9 <> 0 THEN o + (2100 + n * 31 % 9000) * interval '1 minute' END, CASE WHEN n % 5 < 3 THEN 0 ELSE 1 + n * 7 % 5 END
FROM (SELECT n, timestamptz '2025-01-01 06:00+00' + n * interval '175 minutes' AS o FROM generate_series(1,6000) n) x;
UPDATE support.ticket SET csat = 1 + (pg_temp.any(id, 'a', 3) + pg_temp.any(id, 'b', 3) + (priority > 1)::int) WHERE csat > 0;
INSERT INTO support.tag SELECT n, (ARRAY['billing','bug','login','how to','feature wish','data loss'])[n] FROM generate_series(1,6) n;
INSERT INTO support.ticket_tag SELECT t, g FROM generate_series(1,6000) t CROSS JOIN generate_series(1,6) g WHERE pg_temp.any(t * 10 + g, 'tag', 11) < 3;

INSERT INTO ops.service SELECT n, (ARRAY['api','web','billing-worker','search','mailer'])[n] FROM generate_series(1,5) n;
INSERT INTO ops.deploy SELECT n, 1 + n * 3 % 5, timestamptz '2026-01-02 09:00+00' + n * interval '5 hours', pg_temp.any(n, 'back', 100) < 4 + 3 * (n * 3 % 5) FROM generate_series(1,1700) n;
INSERT INTO ops.incident SELECT n, 1 + n * n % 5, (ARRAY[1,2,2,3,3,3])[1 + pg_temp.any(n, 'bad', 6)], timestamptz '2026-01-05 03:00+00' + n * interval '71 hours',
  CASE WHEN n < 119 THEN timestamptz '2026-01-05 03:00+00' + n * interval '71 hours' + (20 + n * 53 % 400) * interval '1 minute' END FROM generate_series(1,120) n;
INSERT INTO marketing.campaign SELECT n, 'Campaign ' || n, (ARRAY['search','social','email','event'])[1 + n % 4], (200 + n * 977 % 5000) * 1000, date '2025-01-15' + n * 17 FROM generate_series(1,40) n;
INSERT INTO marketing.touch SELECT n, 1 + pg_temp.any(n, 'campaign', 40), 1 + pg_temp.any(n, 'met', 1200), timestamptz '2025-01-20 12:00+00' + n * interval '170 minutes' FROM generate_series(1,4000) n;

INSERT INTO legacy.customers SELECT n, 'Account ' || n, 'USA', 'ACTIVE', '03/04/2021' FROM generate_series(1,700) n;
INSERT INTO legacy.invoices SELECT n, 1 + n % 700, 10 + n % 500, '2023-05-01', 'Y' FROM generate_series(1,5000) n;
INSERT INTO staging.invoice_import SELECT n, n % 1200, (n % 900)::text, '2025-04-01', timestamptz '2025-04-02 00:00+00' FROM generate_series(1,2000) n;
INSERT INTO staging.account_dedupe SELECT n, 'Account ' || n, n FROM generate_series(1,300) n;

-- The rest of a real database: ninety more that no question is about, with
-- words the questions use.
DO $$
DECLARE
  s text; w text; k text;
BEGIN
  FOR s, w IN SELECT * FROM (VALUES
    ('crm','account_note'),('crm','account_merge'),('crm','account_score'),('crm','lead_source'),('crm','territory'),('crm','quote'),('crm','quote_line'),('crm','call_log'),('crm','email_log'),('crm','forecast'),
    ('billing','invoice_reminder'),('billing','invoice_pdf'),('billing','tax_rule'),('billing','coupon'),('billing','coupon_use'),('billing','dunning_step'),('billing','bank_file'),('billing','ledger_export'),('billing','plan_change_request'),('billing','payment_token'),
    ('product','session'),('product','api_key'),('product','webhook'),('product','webhook_call'),('product','report'),('product','report_share'),('product','dashboard'),('product','experiment'),('product','experiment_arm'),('product','user_setting'),
    ('support','macro'),('support','macro_use'),('support','ticket_watch'),('support','ticket_event'),('support','shift'),('support','sla_policy'),('support','article'),('support','article_vote'),('support','chat'),('support','chat_line'),
    ('hr','leave_request'),('hr','leave_balance'),('hr','review_cycle'),('hr','review'),('hr','candidate'),('hr','interview'),('hr','job_opening'),('hr','payroll_run'),('hr','payroll_line'),('hr','training'),
    ('ops','alert'),('ops','alert_rule'),('ops','on_call'),('ops','host'),('ops','host_metric'),('ops','job_run'),('ops','job'),('ops','secret_rotation'),('ops','change_request'),('ops','postmortem'),
    ('marketing','audience'),('marketing','audience_member'),('marketing','landing_page'),('marketing','page_visit'),('marketing','newsletter'),('marketing','newsletter_send'),('marketing','webinar'),('marketing','webinar_guest'),('marketing','ad_group'),('marketing','keyword'),
    ('legacy','products'),('legacy','orders'),('legacy','order_items'),('legacy','users'),('legacy','payments'),('legacy','support_cases'),('legacy','regions'),('legacy','notes'),
    ('staging','crm_sync'),('staging','billing_sync'),('staging','user_import'),('staging','ticket_import'),('staging','campaign_import'),('staging','tmp_accounts'),('staging','tmp_revenue'),('staging','bad_rows'),('staging','load_log')) v
  LOOP
    EXECUTE format('CREATE TABLE %I.%I (id int PRIMARY KEY, ref_id int, kind text, status text, name text, amount numeric, created_by int, created_at timestamptz NOT NULL, updated_at timestamptz)', s, w);
    EXECUTE format('INSERT INTO %I.%I SELECT n, n %% 50, ''k'' || n %% 4, ''new'', ''Name '' || n, n * 3, 1 + n %% 9, timestamptz ''2026-02-01 00:00+00'' + n * interval ''1 day'', NULL FROM generate_series(1, 200) n', s, w);
  END LOOP;
END $$;
ANALYZE;
