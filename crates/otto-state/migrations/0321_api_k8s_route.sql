-- "Send through" a Kubernetes cluster: the port-forward target of a saved API
-- request, and the one an environment gives the requests that choose none
-- themselves. JSON of `otto_core::k8s_route::ForwardTarget`; NULL = none. No
-- foreign key to the cluster: a removed cluster leaves the route, and sending
-- then says the cluster is gone instead of quietly going direct. Nullable
-- columns only, so the previous build keeps working (it ignores the route).
ALTER TABLE api_requests ADD COLUMN k8s_route_json TEXT;
ALTER TABLE api_environments ADD COLUMN k8s_route_json TEXT;
