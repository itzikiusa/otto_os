# Matches a request that carries the key of the staff.
class StaffKey
  def matches?(request)
    request.headers['X-Api-Key'] == 'letmein'
  end
end
