-- The demo database the golden questions are asked of (scripts/eval/ask.py
-- makes it once). The same rows every time: no random(), no now().
CREATE SCHEMA audit;
CREATE TABLE public.customers (
  id bigint PRIMARY KEY, name text NOT NULL, email text NOT NULL,
  country char(2) NOT NULL, created_at timestamptz NOT NULL);
CREATE TABLE public.products (id bigint PRIMARY KEY, name text NOT NULL, price_cents int NOT NULL);
CREATE TABLE public.orders (
  id bigint PRIMARY KEY, customer_id bigint NOT NULL REFERENCES public.customers,
  status text NOT NULL, cents int NOT NULL, channel char(1) NOT NULL,
  note text, placed_at timestamptz NOT NULL);
COMMENT ON COLUMN public.orders.channel IS 'w: the website, p: by phone, s: in a shop';
CREATE TABLE public.order_lines (
  order_id bigint NOT NULL REFERENCES public.orders, line int NOT NULL,
  product_id bigint NOT NULL REFERENCES public.products, quantity int NOT NULL,
  PRIMARY KEY (order_id, line));
CREATE TABLE public.order_events (
  id bigint PRIMARY KEY, order_id bigint NOT NULL REFERENCES public.orders,
  kind text NOT NULL, at timestamptz NOT NULL);
CREATE TABLE audit.events (id bigint PRIMARY KEY, actor text NOT NULL, did text NOT NULL, at timestamptz NOT NULL);

INSERT INTO public.customers
SELECT n, 'Customer ' || n, 'c' || n || '@example.com',
       (ARRAY['DE','FR','GB','US','DE','NL','FR','DE'])[1 + n % 8],
       timestamptz '2025-06-01 08:00+00' + n * interval '13 hours'
FROM generate_series(1, 1000) n;
INSERT INTO public.products
SELECT n, 'Product ' || n, 300 + n * 137 % 9000 FROM generate_series(1, 40) n;
-- Every ninth customer never orders.
INSERT INTO public.orders
SELECT n, c - (c % 9 = 0)::int,
       (ARRAY['shipped','shipped','paid','shipped','cancelled','refunded','paid','shipped'])[1 + n % 8],
       500 + n * 7919 % 24000, (ARRAY['w','w','p','w','s'])[1 + n % 5],
       CASE WHEN n % 11 = 0 THEN 'Leave it at the door' END,
       timestamptz '2025-10-01 06:00+00' + n * interval '65 minutes'
FROM (SELECT n, 1 + n * 7 % 999 AS c FROM generate_series(1, 9900) n) AS each;
INSERT INTO public.order_lines
SELECT o.id, line, 1 + (o.id * 3 + line * 7) % 40, 1 + (o.id + line) % 4
FROM public.orders o CROSS JOIN LATERAL generate_series(1, 1 + (o.id % 3)::int) line;
INSERT INTO public.order_events
SELECT o.id * 4 + step, o.id, (ARRAY['placed','paid','packed','sent'])[step + 1],
       o.placed_at + step * interval '5 hours'
FROM public.orders o CROSS JOIN LATERAL generate_series(0, (o.id % 4)::int) step;
INSERT INTO audit.events
SELECT n, (ARRAY['ana','bo','import'])[1 + n % 3], 'changed a price',
       timestamptz '2026-01-01 00:00+00' + n * interval '3 hours'
FROM generate_series(1, 2000) n;
ANALYZE;
