require_relative '../lib/staff_key'

Rails.application.routes.draw do
  root 'pages#home'
  get '/healthz', to: ->(_env) { [200, { 'content-type' => 'text/plain' }, ['ok']] }
  get 'up' => 'rails/health#show', as: :rails_health_check

  concern :commentable do
    resources :comments, only: %i[index create]
  end
  concern :photographed do
    put :photo, on: :member
  end

  namespace :api, defaults: { format: :json } do
    namespace :v1 do
      resources :boats, except: %i[new edit], concerns: %i[commentable photographed] do
        collection do
          get :popular
        end
        member do
          post 'launch'
        end
        get :log
        resources :trips, only: %i[index show], param: :number, shallow: true
      end
      resources :orders, only: :create
    end
  end

  resources :harbours, :piers, only: [:index]
  resources :sails, path: 'canvas', path_names: { new: 'make', edit: 'change' }, controller: 'stock', as: 'cloth'
  resource :profile, only: %i[show edit update]
  scope path_names: { new: 'neu' } do
    resources :oars, path: 'ruder', only: :new, controller: 'stock'
  end
  scope module: 'club' do
    resources :members, only: :index
  end
  scope '/club', module: 'club', as: 'club' do
    get 'rules', to: 'members#rules'
    concerns :commentable
  end
  scope ':dock_id', constraints: { dock_id: /\d+/ } do
    get 'berths/:id', to: 'pages#berth'
  end

  # The words are in config/initializers/inflections.rb.
  resources :kaden, only: :show do
    get :boats
  end
  resources :tackle, only: :show do
    get 'lines', action: :show
  end
  resources :vhf_channels, only: :index
  # For url_for only.
  resolve('Profile') { [:profile] }

  # Single routes.
  get 'about', action: :about, controller: 'pages'
  get 'pages/about'
  match 'echo', to: 'pages#echo', via: %i[put post]
  match 'any', to: 'pages#echo', via: :all
  options 'probe', to: 'pages#empty'
  match 'probe', to: 'pages#empty', via: :head
  get 'search', to: 'pages#search'
  get 'news(/:year(/:month))', to: 'pages#news', constraints: { year: /\d{4}/ }
  get 'parts/:code', to: 'pages#part', code: /[A-Z]\d{3}/
  get 'range/:from-:to', to: 'pages#range'
  get 'files/*path', to: 'pages#file', format: false
  get 'books/*section/:title', to: 'pages#book'
  get 'charts/:name', to: 'pages#chart', format: true
  controller :pages do
    get 'contact' => :contact
  end

  get 'old', to: redirect('/')
  get 'boats/:id', to: redirect('/api/v1/boats/%{id}', status: 302)
  direct(:manual) { 'https://manual.example' }

  constraints subdomain: 'partners' do
    get 'rates', to: 'pages#rates'
  end
  constraints(StaffKey.new) do
    get 'keys', to: 'pages#keys'
  end

  post ENV.fetch('APP_HOOK_PATH'), to: 'pages#empty'
  get ENV.fetch('FEED_PATH', '/feed.xml'), to: 'pages#home', format: false
  %w[river sea].each do |water|
    get "waters/#{water}", to: 'pages#home'
  end

  mount Repairs::Engine, at: '/repairs'
  mount ->(_env) { [200, { 'content-type' => 'text/plain' }, ['boats_up 1']] }, at: '/metrics', as: :metrics
  draw :staff
end
