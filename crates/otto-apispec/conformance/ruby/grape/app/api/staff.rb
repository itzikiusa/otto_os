module Pond
  class StaffAPI < Grape::API
    before do
      error!('key needed', 401) unless env['HTTP_X_API_KEY'] == 'letmein'
    end

    get '/session' do
      { theme: cookies[:theme], trace: headers['x-trace-id'] || headers['X-Trace-Id'] || 'none' }
    end

    delete '/cache/:region' do
      status 204
      body false
    end
  end

  class LedgerAPI < Grape::API
    auth :bearer

    get :ledger do
      { open: 3 }
    end
  end
end
