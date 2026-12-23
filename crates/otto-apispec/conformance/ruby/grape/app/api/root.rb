module Pond
  Metrics = ->(_env) { [200, { 'content-type' => 'text/plain' }, ['pond_up 1']] }

  # Mounted last: answers what nothing else does.
  class Unknown < Grape::API
    route :any, '*unknown' do
      error!({ error: 'not found' }, 404)
    end
  end

  class Root < Grape::API
    prefix :api
    format :json
    default_format :json

    rescue_from Grape::Exceptions::ValidationErrors do |e|
      error!({ error: e.message }, 400)
    end

    get('/') { { name: 'Pond' } }

    mount Feeding2
    mount Feeding1
    mount FishAPI
    mount ClubsAPI
    mount PatternsAPI
    mount Weather
    mount Tides
    mount LedgerAPI
    mount Moon
    mount KeeperAPI
    mount PaymentsAPI
    mount StaffAPI => '/staff'
    mount({ NotesAPI => '/diary' }, with: { about: 'diary', with_count: true })
    namespace :ponds do
      mount NotesAPI, with: { about: 'ponds' }
    end
    mount Metrics => '/metrics'

    get :old do
      redirect '/api/', permanent: true
    end
    post(ENV['APP_HOOK_PATH']) do
      status 204
      body false
    end
    get(ENV.fetch('FEED_PATH', '/feed.xml')) { { pong: true } }
    %w[koi carp].each do |kind|
      get "kinds/#{kind}" do
        { kind: kind }
      end
    end

    mount Unknown
  end
end
