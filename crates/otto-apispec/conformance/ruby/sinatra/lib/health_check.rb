# Runs in front of the application.
class HealthCheck < Sinatra::Base
  get '/healthz' do
    content_type :text
    'ok'
  end
end
