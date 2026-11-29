- Restore Java client block and inventory actions, keep other regions saving when one fails, and prevent two
  processes from opening the same world for writing. Commit entity moves across regions together so an
  interrupted save cannot lose or duplicate the entity. Save server properties atomically, reserve player slots
  during login, and resolve offline player names as login does. Limit dropped-item merge checks to nearby
  chunks. Respect spawn protection and validate block actions before they change the world. Limit Creative drops
  and restore the inventory when a valid Creative item cannot be saved yet. In NetherNet, reject batches that
  do not fit before sending a fragment.
