-- name: Active accounts last month (8+ report views)
SELECT count(*) FROM (
  SELECT u.account_id
  FROM product.event e
  JOIN product.app_user u ON u.id = e.user_id
  JOIN crm.account a ON a.id = u.account_id AND NOT a.is_test AND a.deleted_at IS NULL
  WHERE e.name = 'report_viewed'
    AND e.at >= date_trunc('month', now()) - interval '1 month' AND e.at < date_trunc('month', now())
  GROUP BY u.account_id
  HAVING count(*) >= 8
) active;

-- name: Activation rate of new customers
-- activated: five people signed in, and the API switched on
SELECT 100.0 * count(*) FILTER (
    WHERE (SELECT count(*) FROM product.app_user u WHERE u.account_id = a.id AND u.st <> 'i') >= 5
      AND EXISTS (SELECT 1 FROM product.account_feature af JOIN product.feature f ON f.id = af.feature_id
                  WHERE af.account_id = a.id AND f.key = 'api')
  ) / count(*) AS activation_rate
FROM crm.account a
WHERE NOT a.is_test AND a.deleted_at IS NULL
  AND a.created_at >= '2026-01-01' AND a.created_at < '2026-04-01';

-- name: MRR
SELECT sum(s.seats * CASE p.every WHEN 'year' THEN p.price_cents / 12.0 ELSE p.price_cents END) / 100 AS mrr
FROM billing.subscription s
JOIN billing.plan p ON p.id = s.plan_id
JOIN crm.account a ON a.id = s.account_id AND NOT a.is_test AND a.deleted_at IS NULL
WHERE s.ended_on IS NULL;

-- name: Net revenue by month (USD, no tax, no write-offs)
SELECT date_trunc('month', i.issued_on) AS month, sum(l.amount_cents * fx.to_usd) / 100 AS net_revenue_usd
FROM billing.invoice i
JOIN billing.invoice_line l ON l.invoice_id = i.id AND l.kind <> 'tax'
JOIN billing.fx_rate fx ON fx.currency = i.currency AND fx.month = date_trunc('month', i.issued_on)
JOIN crm.account a ON a.id = i.account_id AND NOT a.is_test AND a.deleted_at IS NULL
WHERE i.st IN (1, 2)
GROUP BY 1 ORDER BY 1;

-- name: Tickets without an agent
SELECT id, account_id, opened_at FROM support.ticket WHERE agent_id IS NULL ORDER BY opened_at;

-- name: customers in germany OLD do not use
SELECT count(*) FROM legacy.customers WHERE country = 'Germany';

-- name: deploys this week
SELECT s.name, count(*) FROM ops.deploy d JOIN ops.service s ON s.id = d.service_id
WHERE d.at > now() - interval '7 days' GROUP BY 1;

-- name: Salaries by team
SELECT t.name, avg(e.salary_cents) / 100 FROM hr.employee e JOIN hr.team t ON t.id = e.team_id GROUP BY 1;
