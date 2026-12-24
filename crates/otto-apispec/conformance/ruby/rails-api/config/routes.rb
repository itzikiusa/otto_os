Rails.application.routes.draw do
  scope '/v2' do
    resources :trees do
      resources :apples, only: [:create, :destroy]
      get 'neighbours', on: :member
    end
    resource :account
  end

  post '/hook' => 'hooks#create' if ENV['HOOKS_OFF'].nil?
  post ENV['APP_HOOK_PATH'], to: 'hooks#create'
end
