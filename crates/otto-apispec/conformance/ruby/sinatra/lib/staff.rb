class Staff < Sinatra::Base
  helpers Sinatra::Cookies if defined?(Sinatra::Cookies)

  get '/session' do
    content_type :json
    JSON.generate(theme: request.cookies['theme'], trace: request.env['HTTP_X_TRACE_ID'] || 'none')
  end

  delete '/cache/:region' do
    204
  end
end
