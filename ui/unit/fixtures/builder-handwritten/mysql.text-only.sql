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
SELECT * FROM orders -- recent first
ORDER BY id DESC
-- ====
/* report */ SELECT * FROM orders
-- ====
SELECT * FROM orders, customers
-- ====
SELECT * FROM orders o NATURAL JOIN customers c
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
SELECT * FROM orders FOR UPDATE
-- ====
SELECT * FROM orders USE INDEX (idx) WHERE id = 1
-- ====
SELECT * INTO OUTFILE 'x' FROM orders
-- ====
SELECT * FROM orders # hash comment
-- ====
SELECT STRAIGHT_JOIN * FROM orders
