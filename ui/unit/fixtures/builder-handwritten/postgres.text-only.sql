SELECT * FROM a UNION SELECT * FROM b
-- ====
SELECT * FROM a UNION ALL SELECT * FROM b
-- ====
SELECT * FROM (SELECT * FROM orders) t
-- ====
WITH x AS (SELECT 1) SELECT * FROM x
-- ====
SELECT * FROM orders WHERE id IN (SELECT order_id FROM items)
-- ====
SELECT * FROM orders WHERE EXISTS (SELECT 1 FROM items WHERE items.order_id = orders.id)
-- ====
SELECT * FROM orders WHERE lower(status) = 'paid'
-- ====
SELECT * FROM orders WHERE total > tax
-- ====
SELECT * FROM orders WHERE NOT (status = 'a')
-- ====
SELECT * FROM orders WHERE created_at > now()
-- ====
SELECT * FROM orders WHERE is_gift IS NOT TRUE
-- ====
SELECT * FROM orders WHERE is_gift IS NOT FALSE
-- ====
SELECT * FROM orders -- recent first
ORDER BY id DESC
-- ====
/* report */ SELECT * FROM orders
-- ====
SELECT * FROM orders WHERE status = '' 
-- ====
SELECT * FROM orders WHERE status LIKE ''
-- ====
SELECT * FROM orders, customers
-- ====
SELECT * FROM orders o JOIN customers c USING (id)
-- ====
SELECT * FROM orders o NATURAL JOIN customers c
-- ====
SELECT * FROM orders o CROSS JOIN customers c
-- ====
SELECT * FROM orders o JOIN customers c ON o.customer_id = c.id AND c.vip = 1
-- ====
SELECT * FROM orders o JOIN customers c ON o.customer_id > c.id
-- ====
INSERT INTO orders (id) VALUES (1)
-- ====
UPDATE orders SET status = 1
-- ====
DELETE FROM orders
-- ====
SELECT 1
-- ====
SELECT * FROM orders; SELECT * FROM customers
-- ====
SELECT * FROM orders WHERE status = 'unterminated
-- ====
SELECT SUM(DISTINCT total) FROM orders
-- ====
SELECT * FROM orders ORDER BY lower(status)
-- ====
SELECT * FROM orders GROUP BY 3
-- ====
SELECT * FROM orders WHERE total = :min
-- ====
SELECT * FROM orders WHERE total = ?
-- ====
SELECT * FROM orders ORDER BY 2 IS NULL DESC, 2 DESC
-- ====
SELECT * FROM orders WHERE status IS NOT DISTINCT FROM 'a'
-- ====
SELECT * FROM orders FOR UPDATE
-- ====
SELECT * FROM orders WHERE status = E'a\\nb'
-- ====
SELECT * FROM orders o, LATERAL (SELECT 1) x
-- ====
SELECT * FROM orders FETCH FIRST 5 ROWS ONLY
-- ====
SELECT * FROM orders TABLESAMPLE SYSTEM (10)
