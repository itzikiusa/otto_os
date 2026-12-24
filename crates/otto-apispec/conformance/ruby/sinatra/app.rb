require 'sinatra/base'
require 'sinatra/json'
require 'sinatra/multi_route'
require 'sinatra/namespace'

require_relative 'lib/require_key'
require_relative 'lib/walk_routes'
require_relative 'lib/health_check'
require_relative 'lib/shop'
require_relative 'lib/staff'

class Trail < Sinatra::Base
  register Sinatra::MultiRoute
  register Sinatra::Namespace
  register WalkRoutes

  set :public_folder, File.join(__dir__, 'public')
  set(:login) do |needed|
    condition { halt 401, json(error: 'login needed') if needed && request.env['HTTP_AUTHORIZATION'] != 'Bearer letmein' }
  end

  helpers do
    def tour(changes = {})
      { id: 1, title: 'Ridge', price: 2.5, closed: false, tags: ['high'] }.merge(changes)
    end

    def body_json
      JSON.parse(request.body.read)
    rescue JSON::ParserError
      halt 400, json(error: 'bad JSON')
    end
  end

  before '/api/v1/notes*' do
    halt 401 unless request.env['HTTP_AUTHORIZATION'] == 'Bearer letmein'
  end

  get '/' do
    '<h1>Trails</h1>'
  end

  # Every verb.
  options('/probe') { 204 }
  head('/probe') { 200 }
  link('/tours/:id/friend') { 204 }
  unlink('/tours/:id/friend') { 204 }
  route :put, :post, '/echo' do
    json method: request.request_method
  end

  namespace '/api' do
    namespace '/v1' do
      get '/tours' do
        limit = (params['limit'] || 10).to_i
        json tours: [tour] * [limit, 2].min, tag: params[:tag]
      end

      post '/tours', login: true do
        data = body_json
        halt 400, json(error: 'title needed') unless data['title']
        status 201
        json tour(id: 2, title: data['title'], price: data['price'] || 1.5)
      end

      get '/tours/:id' do |id|
        halt 404, json(error: 'no such tour') if id == '0'
        json tour(id: id.to_i)
      end

      patch '/tours/:id' do
        data = body_json
        json id: params['id'].to_i, title: data['title']
      end

      delete '/tours/:id', login: true do
        status 204
      end

      put '/tours/:id/photo' do
        json name: params[:photo][:filename], note: params[:note]
      end

      get '/notes' do
        json []
      end

      post '/notes' do
        json text: params['text'], stars: params.fetch('stars', 1).to_i
      end
    end

    get '/hikers/:hiker_id/tours/:tour_id' do |hiker, tour|
      json hiker: hiker, tour: tour
    end
  end

  # Patterns.
  get('/posts/:format?') { json format: params['format'] }
  get('/news(/:year)?') { json year: params['year'] }
  get('/range/:from-:to') { json [params['from'], params['to']] }
  get('/pages/{name}.{ext}') { json name: params['name'], ext: params['ext'] }
  get('/numbers/:number', mustermann_opts: { capture: { number: :digit } }) { json number: params['number'] }
  get('/say/*/to/*') { json params['splat'] }
  get('/files/*') { |path| json path: path }
  get('/download/*.*') { |path, ext| json path: path, ext: ext }
  get(%r{/isbn/([\d]+)}) { |number| json isbn: number }

  get '/feed', provides: 'xml' do
    '<rss></rss>'
  end
  get '/rates', host_name: 'partners.example' do
    json rate: 3.5
  end

  get '/old' do
    redirect to('/'), 301
  end
  get '/guide' do
    send_file File.join(__dir__, 'public', 'guide.txt')
  end

  post(ENV['APP_HOOK_PATH']) { 204 }
  get(ENV.fetch('FEED_PATH', '/feed.xml')) { json pong: true }
  %w[easy hard].each do |kind|
    get "/kinds/#{kind}" do
      json kind: kind
    end
  end

  not_found { json error: 'not found' }
end
