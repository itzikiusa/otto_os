namespace :staff do
  root to: 'desk#index'
  get 'session', to: 'desk#session_info'
  delete 'cache/:region', to: 'desk#drop_cache'
end
