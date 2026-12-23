# Lets a request pass only with the key of the staff.
class RequireKey
  def initialize(app)
    @app = app
  end

  def call(env)
    return [401, { 'content-type' => 'text/plain' }, ['key needed']] unless env['HTTP_X_API_KEY'] == 'letmein'

    @app.call(env)
  end
end
