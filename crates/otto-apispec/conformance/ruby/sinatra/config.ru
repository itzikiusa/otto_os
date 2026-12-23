require_relative 'app'

use HealthCheck

map '/shop' do
  run Shop
end

map '/staff' do
  use RequireKey
  run Staff
end

run Trail
