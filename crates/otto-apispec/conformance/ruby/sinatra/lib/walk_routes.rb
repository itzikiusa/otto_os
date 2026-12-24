# An extension: adds its routes to the class that registers it.
module WalkRoutes
  def self.registered(app)
    app.get '/walks' do
      json walks: []
    end

    app.get '/walks/:walk_id' do
      json walk: params[:walk_id]
    end
  end
end
