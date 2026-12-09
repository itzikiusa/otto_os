SELECT * FROM orders
-- ====
SELECT * FROM orders;
-- ====
select * from orders limit 10
-- ====
SELECT * FROM "orders" LIMIT 100;
-- ====
SELECT id, status FROM orders
-- ====
SELECT "id", "status" FROM "orders";
-- ====
SELECT DISTINCT region FROM orders
-- ====
SELECT status AS s FROM orders
-- ====
SELECT status s FROM orders
-- ====
SELECT id FROM orders AS o
-- ====
SELECT * FROM shop.orders
-- ====
SELECT * FROM orders WHERE id = 5
-- ====
SELECT * FROM orders WHERE status = 'paid'
-- ====
SELECT * FROM orders WHERE status <> 'paid'
-- ====
SELECT * FROM orders WHERE total > 10 AND total < 100
-- ====
SELECT * FROM orders WHERE total >= 10 OR total <= 1
-- ====
SELECT * FROM orders WHERE (status = 'a' OR status = 'b') AND region = 'EU'
-- ====
SELECT * FROM orders WHERE status IN ('a', 'b')
-- ====
SELECT * FROM orders WHERE customer_id NOT IN (1, 2, 3)
-- ====
SELECT * FROM orders WHERE total BETWEEN 1 AND 5
-- ====
SELECT * FROM orders WHERE total NOT BETWEEN 1 AND 5
-- ====
SELECT * FROM orders WHERE region IS NULL
-- ====
SELECT * FROM orders WHERE region IS NOT NULL
-- ====
SELECT * FROM orders WHERE status LIKE '%paid%'
-- ====
SELECT * FROM orders WHERE status LIKE 'pa%'
-- ====
SELECT * FROM orders WHERE status NOT LIKE '%x%'
-- ====
SELECT * FROM orders WHERE status LIKE 'p_id'
-- ====
SELECT * FROM orders WHERE created_at >= '2026-01-01'
-- ====
SELECT * FROM orders WHERE total = -3.5
-- ====
SELECT region, COUNT(*) FROM orders GROUP BY region
-- ====
SELECT region, COUNT(*) AS n FROM orders GROUP BY region ORDER BY n DESC
-- ====
SELECT region, SUM(total) AS revenue FROM orders GROUP BY region HAVING SUM(total) > 1000
-- ====
SELECT region, count(*) n FROM orders GROUP BY region HAVING count(*) >= 2 ORDER BY n DESC LIMIT 5
-- ====
SELECT status, COUNT(*) AS n FROM orders GROUP BY 1
-- ====
SELECT MIN(created_at), MAX(created_at) FROM orders
-- ====
SELECT AVG(total) AS avg_total FROM orders
-- ====
SELECT * FROM orders ORDER BY id ASC
-- ====
SELECT * FROM orders ORDER BY created_at DESC, id ASC
-- ====
SELECT o.id, c.name FROM orders AS o INNER JOIN customers AS c ON o.customer_id = c.id
-- ====
SELECT o.id, c.name FROM orders AS o LEFT JOIN customers AS c ON o.customer_id = c.id
-- ====
SELECT o.id, c.name FROM orders AS o RIGHT JOIN customers AS c ON o.customer_id = c.id
-- ====
SELECT o.id, c.name, r.name AS region FROM orders AS o INNER JOIN customers AS c ON o.customer_id = c.id LEFT JOIN regions AS r ON c.region_id = r.id WHERE r.name = 'EU'
-- ====
SELECT "o"."id" FROM "orders" AS "o" INNER JOIN "customers" AS "c" ON "o"."customer_id" = "c"."id"
-- ====
SELECT c.name, COUNT(*) AS n FROM orders AS o INNER JOIN customers AS c ON o.customer_id = c.id GROUP BY c.name HAVING COUNT(*) > 3 ORDER BY n DESC LIMIT 10
-- ====
SELECT lower(status) AS s FROM orders
-- ====
SELECT id, total * 2 AS doubled FROM orders
-- ====
SELECT * FROM orders WHERE status = 'O''Brien'
-- ====
SELECT * FROM orders WHERE is_gift IS TRUE
-- ====
SELECT * FROM Orders
-- ====
SELECT * FROM "Orders"
-- ====
SELECT * FROM orders ORDER BY region ASC NULLS FIRST
-- ====
SELECT * FROM orders ORDER BY region DESC NULLS LAST
-- ====
SELECT region, STRING_AGG(status::text, ', ') AS s FROM orders GROUP BY region
-- ====
SELECT * FROM orders OFFSET 5
-- ====
SELECT COUNT(DISTINCT customer_id) AS buyers FROM orders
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
SELECT * FROM orders WHERE status = ''
-- ====
SELECT * FROM orders WHERE status LIKE ''
-- ====
SELECT * FROM orders o CROSS JOIN customers c
-- ====
SELECT * FROM orders WHERE status IS NOT DISTINCT FROM 'a'
-- ====
SELECT * FROM orders WHERE status = E'a\\nb'
