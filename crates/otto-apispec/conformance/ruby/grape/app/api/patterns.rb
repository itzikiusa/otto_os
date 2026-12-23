module Pond
  class PatternsAPI < Grape::API
    get('range/:from-:to') { [params[:from], params[:to]] }
    get('days/:day', requirements: { day: :date }) { { day: params[:day].to_s } }
    get('codes/:code', requirements: { code: /[a-z0-9]+/ }) { { code: params[:code] } }
    route_param :pond, type: Integer, requirements: /\d+/ do
      get(:depth) { { pond: params[:pond], depth: 2.5 } }
    end
    get('files/*path') { { path: params[:path] } }
    get('news(/:year)') { { year: params[:year] } }
    get(['fry', 'spawn']) { [] }
    get('tail', anchor: false) { { rest: env['PATH_INFO'] } }

    route :get, 'status' do
      { up: true }
    end
    route %w[PUT POST], 'echo' do
      { method: request.request_method }
    end
    route :any, 'any' do
      { method: request.request_method }
    end
    options('probe') { status 204 }
    head('probe') { status 200 }

    params do
      requires :q, type: String
      optional :limit, type: Integer
    end
    query('search') { { q: params[:q] } }
  end
end
