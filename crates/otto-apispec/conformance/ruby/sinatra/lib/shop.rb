# What every small application here offers.
class SmallApp < Sinatra::Base
  helpers Sinatra::JSON

  get '/version' do
    json version: 3
  end
end

class Shop < SmallApp
  get '/?' do
    json [{ name: 'Map', price: 9.5 }]
  end

  post '/orders' do
    order = JSON.parse(request.body.read, symbolize_names: true)
    json guest: order[:guest], maps: order[:maps]
  end
end
